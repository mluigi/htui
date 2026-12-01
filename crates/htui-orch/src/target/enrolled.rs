//! MOD-47 M3 T5b (D2-D4): an enrolled box's own targets. The worker runs a run's steps in a clone
//! on its own box, so the place is the box itself: [`ChannelTargets`] over a production
//! [`LocalChannel`] rooted at `run_root`, with the session left to this box.
//!
//! What differs from the other targets: [`TargetOps::prepare`] clones from the box's own checkout
//! or the repo's remote ([`clone_local`]) instead of seeding from a bundle sent by the driving
//! box; [`TargetOps::stage_collect`] bundles the run branch and uploads it through the store
//! ([`CollectBundleAccess`]); and [`TargetOps::collect`] downloads it ([`collect_uploaded`]).
//! The same code runs on every box: the TUI's instance acts on its own, empty root.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use htui_agent::target_channel::{
    ChannelError, ExecSpec, LocalChannel, StdinFrom, StdoutTo, TargetChannel,
};
use htui_core::model::{
    BoxId, COLLECT_BUNDLE_CHUNK, EMPTY_SHA256, ENROLLED_BUNDLE_CAP, NewCollectBundle, RepoId,
    RunId, TargetBinding,
};
use htui_core::prompt::digest::sha256_hex_file;
use htui_core::store::{CollectBundleAccess, CollectBundleFuture, StepFence, StoreError};
use tokio::io::AsyncReadExt as _;
use uuid::Uuid;

use super::bundle::read_header;
use super::collect::{CollectOutcome, CollectRefusal};
use super::docker::UnreachableTargets;
use super::enrolled_collect::collect_uploaded;
use super::ops::{
    ChannelTargets, CollectRepo, OpsFuture, PlaceRepo, PrepareRepo, RunHost, RunPlace,
    StagedCollect, TargetOps, no_checkout_here,
};
use super::seed::{CloneRequest, PrepareRefusal, RUNS_DIR, Seeded, clear_unfinished, clone_local};
use super::util::{Quarantine, git_in, last_stderr_line};
use crate::isolate::IsolateError;
use crate::isolate::git::{Cli, TRANSFER_TIMEOUT, VERB_TIMEOUT};
use crate::tools::ToolHost;

/// What an upload-only [`CollectBundleAccess`] (an enrolled worker's remote store) answers, as a
/// `StoreError::Constraint`, to every verb that is not an upload. The same sentence as
/// `htui-server`'s `NOT_AVAILABLE`, which cannot be reached from this crate (it does not depend
/// on it, and `htui-core` has no home for it yet): a test pins the text, and the server's own
/// test pins its side.
pub const UPLOAD_ONLY_REFUSAL: &str = "not available to an enrolled worker";

/// How many times a staging upload is begun before its store failure is the refusal.
const UPLOAD_ATTEMPTS: u32 = 3;

/// What [`enrolled_targets`] builds an enrolled box's targets from (MOD-47 M3 T5b).
#[derive(Debug, Clone)]
pub struct EnrolledParts {
    /// This box.
    pub box_id: BoxId,
    /// This server, for labels.
    pub server_id: String,
    /// This box's checkout per repo: the clone's source (D4) and the collect's destination.
    pub checkouts: BTreeMap<RepoId, PathBuf>,
    /// An absolute directory on this box that holds each run's directory (`htui-runs/<run>`),
    /// its snapshots and the bundle quarantines.
    pub run_root: PathBuf,
    /// The tool host of this box's agent runs; the enrolled place needs none of its own.
    pub tools: Option<Arc<dyn ToolHost>>,
    /// Where the run branch's bundle goes: always `host.collect_bundles()`. `None` for a host
    /// with no store: `stage_collect` and `collect` then refuse as `NoBundle`.
    pub bundles: Option<Arc<dyn CollectBundleAccess>>,
    /// The most bytes a staged or collected bundle may hold (at most [`ENROLLED_BUNDLE_CAP`]).
    pub bundle_cap: u64,
    /// The lease owner of this process's engine: the fence the bundle uploads are written under.
    pub owner: Uuid,
}

/// [`TargetOps`] over this box itself.
#[derive(Debug)]
pub struct EnrolledTargets {
    inner: ChannelTargets,
    cli: Cli,
    checkouts: BTreeMap<RepoId, PathBuf>,
    run_root: PathBuf,
    bundles: Option<Arc<dyn CollectBundleAccess>>,
    cap: u64,
    fence: StepFence,
}

/// The enrolled targets of this box; a box with no usable `git` gets targets that say so.
#[must_use]
pub fn enrolled_targets(parts: EnrolledParts) -> Arc<dyn TargetOps> {
    match Cli::locate() {
        Ok(cli) => Arc::new(EnrolledTargets::new(parts, cli)),
        Err(err) => Arc::new(UnreachableTargets {
            why: err.to_string(),
        }),
    }
}

impl EnrolledTargets {
    /// These targets over `cli`.
    #[must_use]
    pub fn new(parts: EnrolledParts, cli: Cli) -> Self {
        let root = parts.run_root.clone();
        let channel_root = root.clone();
        let channels: super::ops::ChannelFactory = Box::new(move |_binding, _run| {
            Ok(Arc::new(LocalChannel::new(channel_root.clone())) as Arc<dyn TargetChannel>)
        });
        let place_root = root.clone();
        let inner = ChannelTargets::new(
            channels,
            cli.clone(),
            parts.checkouts.clone(),
            root.clone(),
            move |_binding| place_root.clone(),
        )
        .with_host(Arc::new(LocalRunHost {
            run_root: root.clone(),
        }));
        Self {
            inner,
            cli,
            checkouts: parts.checkouts,
            run_root: root,
            bundles: parts.bundles,
            cap: parts.bundle_cap.min(ENROLLED_BUNDLE_CAP),
            fence: StepFence::Lease(parts.owner),
        }
    }

    fn channel(&self) -> LocalChannel {
        LocalChannel::new(self.run_root.clone())
    }

    async fn prepare_with(&self, req: &PrepareRepo) -> Result<Seeded, PrepareRefusal> {
        let channel = self.channel();
        let clone = CloneRequest {
            repo: req.repo,
            checkout: self.checkouts.get(&req.repo).cloned(),
            remote_url: req.remote_url.clone(),
            base_branch: req.base_branch.clone(),
            target_dir: req.target_dir.clone(),
            run_branch: req.run_branch.clone(),
        };
        match clone_local(&channel, &clone).await {
            // An interrupted clone: cleared once, then a second `Occupied` is the refusal.
            Err(PrepareRefusal::Occupied { .. }) => {
                clear_unfinished(&channel, &req.target_dir).await?;
                clone_local(&channel, &clone).await
            }
            other => other,
        }
    }

    async fn stage_with(&self, req: &CollectRepo) -> Result<StagedCollect, CollectRefusal> {
        let Some(bundles) = self.bundles.as_deref() else {
            return Err(CollectRefusal::NoBundle { repo: req.repo });
        };
        let channel = self.channel();
        let full_run = format!("refs/heads/{}", req.run_branch);
        let tip = run_tip(&channel, req, &full_run).await?;
        if tip == req.base {
            let marker = NewCollectBundle {
                run: req.run,
                repo: req.repo,
                tip,
                base: req.base.clone(),
                size: 0,
                sha256: EMPTY_SHA256.to_owned(),
            };
            upload(bundles, self.fence, &marker, None).await?;
            return Ok(StagedCollect::Nothing);
        }

        // Held across every await: a refusal, a panic or a dropped future removes the file.
        let quarantine = Quarantine::file(
            self.run_root
                .join(format!("stage-{}.bundle", Uuid::now_v7())),
        );
        let made = channel
            .exec(&ExecSpec {
                verb: "bundle create",
                argv: git_in(
                    &req.target_dir,
                    &[
                        "bundle",
                        "create",
                        "-",
                        &full_run,
                        &format!("^{}", req.base),
                    ],
                ),
                stdin: StdinFrom::Null,
                stdout: StdoutTo::File {
                    path: quarantine.path().to_path_buf(),
                    cap: self.cap,
                },
                timeout: TRANSFER_TIMEOUT,
            })
            .await;
        match made {
            Ok(out) if out.ok() => {}
            Ok(out) => {
                return Err(CollectRefusal::TargetGit {
                    verb: "bundle create",
                    dir: req.target_dir.clone(),
                    stderr: last_stderr_line(&out),
                });
            }
            Err(ChannelError::OverCap { cap, .. }) => {
                return Err(CollectRefusal::BundleTooLarge {
                    size: cap.saturating_add(1),
                    cap,
                });
            }
            Err(err) => return Err(err.into()),
        }
        let file = quarantine.path().to_path_buf();
        let header = {
            let file = file.clone();
            tokio::task::spawn_blocking(move || read_header(&file))
                .await
                .map_err(|err| IsolateError::Git(format!("reading the bundle: {err}")))??
        };
        if !matches!(header.refs.as_slice(), [(hash, name)] if *hash == tip && *name == full_run) {
            return Err(CollectRefusal::Changed {
                expected: format!("{tip} {full_run}"),
                got: format!("{:?}", header.refs),
            });
        }
        let (size, sha256) = {
            let file = file.clone();
            tokio::task::spawn_blocking(move || {
                let size = std::fs::metadata(&file)?.len();
                sha256_hex_file(&file).map(|sha| (size, sha))
            })
            .await
            .map_err(|err| IsolateError::Git(format!("hashing the bundle: {err}")))?
            .map_err(IsolateError::from)?
        };
        let announce = NewCollectBundle {
            run: req.run,
            repo: req.repo,
            tip: tip.clone(),
            base: req.base.clone(),
            size,
            sha256,
        };
        upload(bundles, self.fence, &announce, Some(&file)).await?;
        Ok(StagedCollect::Staged { tip, size })
    }

    async fn collect_with(&self, req: &CollectRepo) -> Result<CollectOutcome, CollectRefusal> {
        let Some(bundles) = self.bundles.as_deref() else {
            return Err(CollectRefusal::NoBundle { repo: req.repo });
        };
        let checkout = self
            .checkouts
            .get(&req.repo)
            .ok_or_else(|| IsolateError::Refused(no_checkout_here(req.repo)))?;
        let access = UploadOnlyAsAbsent(bundles);
        collect_uploaded(&access, &self.cli, req, checkout, &self.run_root, self.cap).await
    }
}

/// `git rev-parse` of the run branch in the clone: its tip.
async fn run_tip(
    channel: &LocalChannel,
    req: &CollectRepo,
    full_run: &str,
) -> Result<String, CollectRefusal> {
    let out = channel
        .exec(&ExecSpec {
            verb: "rev-parse",
            argv: git_in(
                &req.target_dir,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{full_run}^{{commit}}"),
                ],
            ),
            stdin: StdinFrom::Null,
            stdout: StdoutTo::Tail,
            timeout: VERB_TIMEOUT,
        })
        .await?;
    match out.code {
        Some(0) => {}
        Some(1) if out.stdout.trim().is_empty() => {
            return Err(CollectRefusal::NoBranch {
                dir: req.target_dir.clone(),
                branch: req.run_branch.clone(),
            });
        }
        _ => {
            return Err(CollectRefusal::TargetGit {
                verb: "rev-parse",
                dir: req.target_dir.clone(),
                stderr: last_stderr_line(&out),
            });
        }
    }
    let tip = out.stdout.trim();
    if tip.len() != 40 || !tip.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(CollectRefusal::NotAHash {
            got: tip.chars().take(80).collect(),
        });
    }
    Ok(tip.to_owned())
}

fn store_failed(err: &StoreError) -> CollectRefusal {
    IsolateError::Git(format!("the collect bundle store: {err}")).into()
}

fn fence_lost(run: RunId) -> CollectRefusal {
    IsolateError::Git(format!(
        "run {run} no longer holds its lease, so its branch was not uploaded"
    ))
    .into()
}

/// Uploads `announce` and, for a non-empty bundle, the chunks of `file`, finished. A transport
/// failure ([`StoreError::Unreachable`]) restarts the upload from `begin`, up to
/// [`UPLOAD_ATTEMPTS`] times; any other store answer is final.
async fn upload(
    bundles: &dyn CollectBundleAccess,
    fence: StepFence,
    announce: &NewCollectBundle,
    file: Option<&Path>,
) -> Result<(), CollectRefusal> {
    if let Some(sentence) = announce.refusal() {
        return Err(IsolateError::Git(sentence).into());
    }
    let mut attempt = 1;
    loop {
        match upload_once(bundles, fence, announce, file).await {
            Ok(()) => return Ok(()),
            Err(UploadError::Store(StoreError::Unreachable(_))) if attempt < UPLOAD_ATTEMPTS => {
                attempt += 1;
            }
            Err(UploadError::Store(err)) => return Err(store_failed(&err)),
            Err(UploadError::Fenced) => return Err(fence_lost(announce.run)),
            Err(UploadError::Io(err)) => return Err(IsolateError::from(err).into()),
        }
    }
}

enum UploadError {
    Store(StoreError),
    Fenced,
    Io(std::io::Error),
}

impl From<StoreError> for UploadError {
    fn from(err: StoreError) -> Self {
        Self::Store(err)
    }
}

impl From<std::io::Error> for UploadError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

async fn upload_once(
    bundles: &dyn CollectBundleAccess,
    fence: StepFence,
    announce: &NewCollectBundle,
    file: Option<&Path>,
) -> Result<(), UploadError> {
    if !bundles.begin(fence, announce).await? {
        return Err(UploadError::Fenced);
    }
    if let Some(path) = file {
        let mut file = tokio::fs::File::open(path).await?;
        let mut seq = 0_u32;
        loop {
            let mut chunk = vec![0_u8; COLLECT_BUNDLE_CHUNK];
            let mut filled = 0;
            while filled < chunk.len() {
                let read = file.read(&mut chunk[filled..]).await?;
                if read == 0 {
                    break;
                }
                filled += read;
            }
            if filled == 0 {
                break;
            }
            chunk.truncate(filled);
            bundles
                .put_chunk(fence, announce.run, announce.repo, seq, chunk)
                .await?;
            seq += 1;
        }
    }
    if bundles.finish(fence, announce.run, announce.repo).await? {
        Ok(())
    } else {
        Err(UploadError::Fenced)
    }
}

/// The store as the collecting side reads it: an upload-only handle (an enrolled worker's
/// `RemoteWorkerStore`) answers a `Constraint` of [`UPLOAD_ONLY_REFUSAL`] for `meta`, read here
/// as "no bundle". Any other `Constraint` is a real refusal and passes through.
#[derive(Debug)]
struct UploadOnlyAsAbsent<'a>(&'a dyn CollectBundleAccess);

impl CollectBundleAccess for UploadOnlyAsAbsent<'_> {
    fn begin(&self, fence: StepFence, new: &NewCollectBundle) -> CollectBundleFuture<'_, bool> {
        self.0.begin(fence, new)
    }

    fn put_chunk(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        seq: u32,
        data: Vec<u8>,
    ) -> CollectBundleFuture<'_, ()> {
        self.0.put_chunk(fence, run, repo, seq, data)
    }

    fn finish(&self, fence: StepFence, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, bool> {
        self.0.finish(fence, run, repo)
    }

    fn meta(
        &self,
        run: RunId,
        repo: RepoId,
    ) -> CollectBundleFuture<'_, Option<htui_core::model::CollectBundleMeta>> {
        Box::pin(async move {
            match self.0.meta(run, repo).await {
                Err(StoreError::Constraint(why)) if why == UPLOAD_ONLY_REFUSAL => Ok(None),
                other => other,
            }
        })
    }

    fn read_chunk(
        &self,
        run: RunId,
        repo: RepoId,
        seq: u32,
    ) -> CollectBundleFuture<'_, Option<Vec<u8>>> {
        self.0.read_chunk(run, repo, seq)
    }

    fn drop_bundle(&self, run: RunId, repo: RepoId) -> CollectBundleFuture<'_, ()> {
        self.0.drop_bundle(run, repo)
    }

    fn hand_over_collect(&self, run: RunId, to: BoxId) -> CollectBundleFuture<'_, bool> {
        self.0.hand_over_collect(run, to)
    }
}

/// The per-run state of this box's targets: `<run_root>/htui-runs/<run>`.
#[derive(Debug)]
struct LocalRunHost {
    run_root: PathBuf,
}

impl LocalRunHost {
    fn dir(&self, run: RunId) -> PathBuf {
        self.run_root.join(RUNS_DIR).join(run.to_string())
    }
}

impl RunHost for LocalRunHost {
    fn open<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        run: RunId,
    ) -> OpsFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let dir = self.dir(run);
            // Private to this user: a clone holds the run's work (F2).
            let mut builder = tokio::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            builder.mode(0o700);
            builder.create(&dir).await.map_err(|err| {
                format!(
                    "the run directory {} could not be made: {err}",
                    dir.display()
                )
            })
        })
    }

    fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let dir = self.dir(run);
            match tokio::fs::remove_dir_all(&dir).await {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(format!(
                    "the run directory {} could not be removed: {err}",
                    dir.display()
                )),
                _ => Ok(()),
            }
        })
    }

    fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>> {
        Box::pin(async move {
            let root = self.run_root.join(RUNS_DIR);
            let mut entries = match tokio::fs::read_dir(&root).await {
                Ok(entries) => entries,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(err) => return Err(format!("{} could not be listed: {err}", root.display())),
            };
            let mut runs = Vec::new();
            while let Some(entry) = entries
                .next_entry()
                .await
                .map_err(|err| format!("{} could not be listed: {err}", root.display()))?
            {
                if let Some(run) = entry
                    .file_name()
                    .to_str()
                    .and_then(|name| name.parse().ok())
                {
                    runs.push(run);
                }
            }
            Ok(runs)
        })
    }
}

impl TargetOps for EnrolledTargets {
    fn clone_path(&self, binding: &TargetBinding, dir: &str) -> PathBuf {
        self.inner.clone_path(binding, dir)
    }

    fn prepare<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        req: &'a PrepareRepo,
    ) -> OpsFuture<'a, Result<Seeded, PrepareRefusal>> {
        Box::pin(self.prepare_with(req))
    }

    fn collect<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        req: &'a CollectRepo,
    ) -> OpsFuture<'a, Result<CollectOutcome, CollectRefusal>> {
        Box::pin(self.collect_with(req))
    }

    fn stage_collect<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        req: &'a CollectRepo,
    ) -> OpsFuture<'a, Result<StagedCollect, CollectRefusal>> {
        Box::pin(self.stage_with(req))
    }

    fn open<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
    ) -> OpsFuture<'a, Result<(), String>> {
        self.inner.open(binding, run)
    }

    fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, Result<(), String>> {
        self.inner.release(run)
    }

    fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>> {
        self.inner.held()
    }

    fn place<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
        repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, Result<Option<RunPlace>, String>> {
        self.inner.place(binding, run, repos)
    }

    fn place_held<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
        repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, Result<Option<RunPlace>, String>> {
        self.inner.place_held(binding, run, repos)
    }

    fn session(
        &self,
        run: RunId,
        place: &RunPlace,
    ) -> Option<htui_agent::placement::TargetSession> {
        self.inner.session(run, place)
    }
}
