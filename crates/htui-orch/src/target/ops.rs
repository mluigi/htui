//! MOD-132 M2 P3: the seam the engine prepares and collects a driven run through.
//!
//! [`TargetOps`] is dyn-compatible, its futures boxed as
//! [`IsolatorFuture`](crate::isolate::IsolatorFuture)'s are, so `EngineParts.targets` can hold
//! one as `Option<&dyn TargetOps>`. Production passes `None` (no kind is runnable in M2, D1);
//! tests pass [`ChannelTargets`] over the stand-in, or the scripted `FakeTargets` of
//! `crate::fake`.
//!
//! [`ChannelTargets`] maps each request to M1's [`seed`] or [`collect`] through a channel its
//! factory makes from the target's binding. Names on the target are P4's: [`target_dir`] relative to the target's run root, and
//! [`run_branch`] for the clone's branch.
//!
//! MOD-44 M2 P28 adds [`TargetOps::place`]: a driven run's [`RunPlace`], the isolator, verifier
//! and snapshots the engine routes the run's tree and verify work through, and the session a
//! [`RunHost`] gives its agents. [`ChannelTargets`] keeps one per run until
//! [`TargetOps::release`].

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use htui_agent::placement::TargetSession;
use htui_agent::target_channel::{ChannelError, TargetChannel};
use htui_core::model::{RepoId, RunId, TargetBinding};
use htui_core::scrub::{MinimalScrubber, Scrubber};

use crate::isolate::git::Cli;
use crate::isolate::{Clock, IsolateError, Isolator, SystemClock};
use crate::target::collect::{
    COLLECT_CAP, CollectOutcome, CollectRefusal, CollectRequest, Consent, collect,
};
use crate::target::isolate::ChannelIsolator;
use crate::target::seed::{
    PrepareRefusal, RUNS_DIR, SeedRequest, Seeded, adopt_own, clear_unfinished, seed,
};
use crate::target::snapshot::{ChannelSnapshots, snapshots_dir};
use crate::target::verify::ChannelVerifier;
use crate::verify::Verifier;

/// The future a [`TargetOps`] returns: boxed, so the trait stays dyn-compatible.
pub type OpsFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// One repo to seed on a target at prepare (P6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepareRepo {
    /// The run the clone is for (MOD-44 P10).
    pub run: RunId,
    /// The repo.
    pub repo: RepoId,
    /// The branch of this box's checkout the clone starts from: `repo.default_branch` (D4).
    pub base_branch: String,
    /// `origin`'s fetch URL on the target, if it should have one.
    pub remote_url: Option<String>,
    /// The clone's directory, relative to the target's run root ([`target_dir`]).
    pub target_dir: String,
    /// The clone's branch, a short name ([`run_branch`]).
    pub run_branch: String,
}

/// One repo to collect from a target (P9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectRepo {
    /// The run the clone was prepared for (MOD-44 P10).
    pub run: RunId,
    /// The repo.
    pub repo: RepoId,
    /// The clone's directory, as prepared.
    pub target_dir: String,
    /// The clone's branch, as prepared.
    pub run_branch: String,
    /// The commit the clone was seeded at (40 lowercase hex).
    pub base: String,
    /// The branch on this box that moves to the collected tip, a short name.
    pub local_branch: String,
    /// The project's extra host-executing paths (`collect_confirm_paths`).
    pub extra_confirm_paths: Vec<String>,
    /// The person's consent from the `run_collect` row, if any.
    pub consent: Option<Consent>,
}

/// One repo of a driven run's place (MOD-44 P26): the repo, its name, and its clone on the
/// target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceRepo {
    /// The repo.
    pub repo: RepoId,
    /// `repo.name`: the directory a step's tree of the repo takes.
    pub name: String,
    /// The clone's directory, relative to the target's run root: `run_collect.target_dir`
    /// (`htui-runs/<run>/<repo>`).
    pub clone: String,
}

/// A held copy on this box of a target's committed tree at `HEAD` (MOD-44 P29b, R1 O-M4).
///
/// While alive, the [`TreeSnapshots`] that issued it keeps the directory on disk; dropping it
/// releases the caller's hold so copies older than
/// [`KEPT_SNAPSHOTS`](crate::target::snapshot::KEPT_SNAPSHOTS) can be evicted once no reader holds
/// them.
#[derive(Debug, Clone)]
pub struct TreeSnapshot {
    path: PathBuf,
    _hold: Option<Arc<dyn fmt::Debug + Send + Sync>>,
}

impl TreeSnapshot {
    /// A snapshot whose directory has no active hold (for test doubles and static trees).
    #[must_use]
    pub fn unguarded(path: PathBuf) -> Self {
        Self { path, _hold: None }
    }

    /// A snapshot whose directory stays valid while `hold` (and every clone of it) is alive.
    #[must_use]
    pub fn with_hold(path: PathBuf, hold: Arc<dyn fmt::Debug + Send + Sync>) -> Self {
        Self {
            path,
            _hold: Some(hold),
        }
    }

    /// The snapshot's directory on this box.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl std::ops::Deref for TreeSnapshot {
    type Target = Path;

    fn deref(&self) -> &Self::Target {
        &self.path
    }
}

impl AsRef<Path> for TreeSnapshot {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

/// MOD-44 P29b: a private copy on this box of a target's committed tree, for excerpts.
pub trait TreeSnapshots: Send + Sync + fmt::Debug {
    /// A private copy on this box of `dir`'s (target-absolute) committed tree at `HEAD`, held
    /// valid while the returned [`TreeSnapshot`] lives, or why not.
    fn snapshot<'a>(&'a self, dir: &'a str) -> OpsFuture<'a, Result<TreeSnapshot, String>>;
}

/// The [`TreeSnapshots`] that copies nothing: every snapshot is refused with
/// [`no_snapshots`].
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSnapshots;

impl TreeSnapshots for NoSnapshots {
    fn snapshot<'a>(&'a self, dir: &'a str) -> OpsFuture<'a, Result<TreeSnapshot, String>> {
        Box::pin(std::future::ready(Err(no_snapshots(dir))))
    }
}

/// [`NoSnapshots`]' refusal.
#[must_use]
pub fn no_snapshots(dir: &str) -> String {
    format!("{dir} cannot be copied from the target: this place takes no snapshots")
}

/// MOD-44 P28: where a driven run's trees, verify commands and sessions live.
#[derive(Debug, Clone)]
pub struct RunPlace {
    /// The run's trees, in its clones on the target.
    pub isolator: Arc<dyn Isolator>,
    /// The run's verify commands, in its trees on the target.
    pub verifier: Arc<dyn Verifier>,
    /// Copies on this box of the target's committed trees, for excerpts.
    pub snapshots: Arc<dyn TreeSnapshots>,
    /// What the target gives the run's sessions; `None` runs them on this box.
    pub session: Option<TargetSession>,
}

/// What [`TargetOps::stage_collect`] did (MOD-47 M3 D3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StagedCollect {
    /// This target is collected by reaching into its clone: nothing was staged.
    NotNeeded,
    /// The run branch is still at the base: the size-0 marker was uploaded.
    Nothing,
    /// The branch's bundle was uploaded.
    Staged {
        /// The run branch's tip.
        tip: String,
        /// The bundle's length in bytes.
        size: u64,
    },
}

/// How the engine reaches a driven run's target (MOD-132 M2 P3).
pub trait TargetOps: Send + Sync + fmt::Debug {
    /// Where `dir` (relative to the target's run root) is, as the target box's checkout path
    /// (D3).
    fn clone_path(&self, binding: &TargetBinding, dir: &str) -> PathBuf;

    /// Seeds `req.target_dir` on the target from this box's checkout of `req.repo`.
    fn prepare<'a>(
        &'a self,
        binding: &'a TargetBinding,
        req: &'a PrepareRepo,
    ) -> OpsFuture<'a, Result<Seeded, PrepareRefusal>>;

    /// Collects `req.run_branch` of the clone into `req.local_branch` of this box's checkout.
    fn collect<'a>(
        &'a self,
        binding: &'a TargetBinding,
        req: &'a CollectRepo,
    ) -> OpsFuture<'a, Result<CollectOutcome, CollectRefusal>>;

    /// MOD-47 M3 D3: on the **driving** box, before the run parks at `collect`, stages
    /// `req.run_branch` of the clone where the person's box can fetch it (a bundle through the
    /// store). [`StagedCollect::Nothing`] means tip == base: the worker still uploads the size-0
    /// marker, so the person's collect settles `nothing` through the same path. The default is
    /// [`StagedCollect::NotNeeded`]: every other target is collected by [`collect`](Self::collect)
    /// reaching into the clone.
    fn stage_collect<'a>(
        &'a self,
        binding: &'a TargetBinding,
        req: &'a CollectRepo,
    ) -> OpsFuture<'a, Result<StagedCollect, CollectRefusal>> {
        let _ = (binding, req);
        Box::pin(std::future::ready(Ok(StagedCollect::NotNeeded)))
    }

    /// MOD-44 P10: makes `run`'s place on the target exist and run; idempotent. `Err` is the
    /// sentence.
    fn open<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
    ) -> OpsFuture<'a, Result<(), String>>;

    /// MOD-44 P10: removes `run`'s place on the target; idempotent, an absent one is `Ok`. It
    /// takes only the run, so a retired or deleted target still has its place removed.
    fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, Result<(), String>>;

    /// MOD-44 P10: the runs whose place this box's targets still hold (the sweep's input).
    fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>>;

    /// MOD-44 P28: `run`'s place on the target, over `repos`' clones; `None` when the run's
    /// trees and sessions are on this box. `Err` is the sentence.
    fn place<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
        repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, Result<Option<RunPlace>, String>>;

    /// MOD-44 R1 O-M1, O-L2: [`place`](Self::place) for a best-effort release (guards, cleanup):
    /// the place `run` holds when there is one, else one made for this call alone, kept by nobody
    /// and with no session, since a release spawns nothing. A later [`place`](Self::place) over
    /// the run's whole scope never answers a place made here. The default is
    /// [`place`](Self::place).
    fn place_held<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
        repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, Result<Option<RunPlace>, String>> {
        self.place(binding, run, repos)
    }

    /// MOD-44 R1 O-M2: what `run`'s next session on `place` is given, read before each session,
    /// so a relay that could not be bound when the place was made is tried again. The default is
    /// the place's own.
    fn session(&self, run: RunId, place: &RunPlace) -> Option<TargetSession> {
        let _ = run;
        place.session.clone()
    }
}

/// MOD-44 P10: what a transport with per-run state adds to [`ChannelTargets`] (MOD-44's
/// container). The three methods are [`TargetOps::open`], [`TargetOps::release`] and
/// [`TargetOps::held`], which [`ChannelTargets`] forwards here.
pub trait RunHost: Send + Sync + fmt::Debug {
    /// Makes `run`'s place on the target exist and run; idempotent. `Err` is the sentence.
    fn open<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
    ) -> OpsFuture<'a, Result<(), String>>;

    /// Removes `run`'s place; idempotent, an absent one is `Ok`.
    fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, Result<(), String>>;

    /// The runs whose place this host still holds.
    fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>>;

    /// MOD-44 P28: what `run`'s sessions are given on the target; `None` runs them on this box.
    fn session(&self, run: RunId) -> Option<TargetSession> {
        let _ = run;
        None
    }
}

/// P4: the clone's directory for `repo` in `run`, relative to the target's run root:
/// `htui-runs/<run>/<repo>`.
#[must_use]
pub fn target_dir(run: RunId, repo: RepoId) -> String {
    format!("{RUNS_DIR}/{run}/{repo}")
}

/// P4: the clone's run branch: `htui/run/<run>`.
#[must_use]
pub fn run_branch(run: RunId) -> String {
    format!("htui/run/{run}")
}

// One named function per sentence (plan P11).

/// `repo` has no checkout on this box, so there is nothing to seed a target from or collect
/// into.
#[must_use]
pub fn no_checkout_here(repo: RepoId) -> String {
    format!("repo {repo} has no checkout on this box to seed a target from or collect into")
}

/// A driven run reached prepare on an engine built without target operations.
#[must_use]
pub fn no_target_ops() -> String {
    "this engine cannot reach a run's target: it was built without target operations".to_owned()
}

/// Makes the channel to a target from its binding, for the run the request is for (MOD-44
/// P10: a container per run).
pub type ChannelFactory = Box<
    dyn Fn(&TargetBinding, RunId) -> Result<Arc<dyn TargetChannel>, ChannelError> + Send + Sync,
>;

/// Answers a target's run root on this box's view of the target box (P4).
type RunRoot = Box<dyn Fn(&TargetBinding) -> PathBuf + Send + Sync>;

/// The real [`TargetOps`]: M1's verbs over a channel per target (P3).
pub struct ChannelTargets {
    channels: ChannelFactory,
    cli: Cli,
    checkouts: BTreeMap<RepoId, PathBuf>,
    scratch: PathBuf,
    cap: u64,
    root: RunRoot,
    host: Option<Arc<dyn RunHost>>,
    /// P28: each run's place, made at its first [`TargetOps::place`] and dropped at its
    /// [`TargetOps::release`], so a run's isolator lives as long as the process holds the run.
    places: Mutex<BTreeMap<RunId, RunPlace>>,
    scrubber: Arc<dyn Scrubber>,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for ChannelTargets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChannelTargets")
            .field("cli", &self.cli)
            .field("checkouts", &self.checkouts)
            .field("scratch", &self.scratch)
            .field("cap", &self.cap)
            .field("host", &self.host)
            .field("places", &self.places_held().len())
            .finish_non_exhaustive()
    }
}

impl ChannelTargets {
    /// `channels` makes each target's channel; `checkouts` is this box's checkout per repo (the
    /// seed's source and the collect's destination); `scratch` is an absolute directory on this
    /// box for bundles and quarantines; `run_root` answers where a target's run root is, so
    /// [`TargetOps::clone_path`] answers an absolute path: the stand-in's home for the stand-in,
    /// the transport's own root for MOD-44 and MOD-131. The collect cap is [`COLLECT_CAP`].
    #[must_use]
    pub fn new(
        channels: ChannelFactory,
        cli: Cli,
        checkouts: BTreeMap<RepoId, PathBuf>,
        scratch: PathBuf,
        run_root: impl Fn(&TargetBinding) -> PathBuf + Send + Sync + 'static,
    ) -> Self {
        Self {
            channels,
            cli,
            checkouts,
            scratch,
            cap: COLLECT_CAP,
            root: Box::new(run_root),
            host: None,
            places: Mutex::default(),
            scrubber: Arc::new(MinimalScrubber::new([])),
            clock: Arc::new(SystemClock),
        }
    }

    /// MOD-44 P27: these targets with the scrubber that masks a verify's output on a place's
    /// [`ChannelVerifier`] and the clock that stamps it; without, nothing is masked (the engine
    /// masks the run's secrets again) and the clock is the system's.
    #[must_use]
    pub fn with_verify(mut self, scrubber: Arc<dyn Scrubber>, clock: Arc<dyn Clock>) -> Self {
        self.scrubber = scrubber;
        self.clock = clock;
        self
    }

    /// MOD-44 P10: these targets with `host`, which [`TargetOps::open`], [`TargetOps::release`]
    /// and [`TargetOps::held`] forward to. Without one, `open` and `release` are `Ok` and `held`
    /// is empty: the stand-in has no per-run state.
    #[must_use]
    pub fn with_host(mut self, host: Arc<dyn RunHost>) -> Self {
        self.host = Some(host);
        self
    }

    /// The most bytes a collect bundle may hold.
    #[must_use]
    pub const fn with_cap(mut self, cap: u64) -> Self {
        self.cap = cap;
        self
    }

    /// This box's checkout of `repo`, or the refusal that names it.
    fn checkout(&self, repo: RepoId) -> Result<&Path, IsolateError> {
        self.checkouts
            .get(&repo)
            .map(PathBuf::as_path)
            .ok_or_else(|| IsolateError::Refused(no_checkout_here(repo)))
    }

    /// The places held now, poison or not: a place is a set of handles, never half-written.
    fn places_held(&self) -> std::sync::MutexGuard<'_, BTreeMap<RunId, RunPlace>> {
        self.places.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// P28: `run`'s cached place, or a new one over the run's channel and run root, kept.
    fn place_of(
        &self,
        binding: &TargetBinding,
        run: RunId,
        repos: &[PlaceRepo],
    ) -> Result<RunPlace, String> {
        let mut places = self.places_held();
        if let Some(place) = places.get(&run) {
            return Ok(place.clone());
        }
        let session = self.host.as_ref().and_then(|host| host.session(run));
        let place = self.make_place(binding, run, repos, session)?;
        places.insert(run, place.clone());
        Ok(place)
    }

    /// R1 O-M1, O-L2: `run`'s cached place, or a new one with no session that is not kept.
    fn place_held_of(
        &self,
        binding: &TargetBinding,
        run: RunId,
        repos: &[PlaceRepo],
    ) -> Result<RunPlace, String> {
        if let Some(place) = self.places_held().get(&run) {
            return Ok(place.clone());
        }
        self.make_place(binding, run, repos, None)
    }

    /// A new place for `run` over its channel and run root, with `session`.
    fn make_place(
        &self,
        binding: &TargetBinding,
        run: RunId,
        repos: &[PlaceRepo],
        session: Option<TargetSession>,
    ) -> Result<RunPlace, String> {
        let channel = (self.channels)(binding, run).map_err(|err| err.to_string())?;
        let root = (self.root)(binding);
        Ok(RunPlace {
            isolator: Arc::new(ChannelIsolator::new(
                Arc::clone(&channel),
                run,
                root.clone(),
                repos.to_vec(),
            )),
            verifier: Arc::new(ChannelVerifier::new(
                Arc::clone(&channel),
                root.clone(),
                Arc::clone(&self.scrubber),
                Arc::clone(&self.clock),
            )),
            snapshots: Arc::new(ChannelSnapshots::new(channel, run, root, &self.scratch)),
            session,
        })
    }

    async fn prepare_with(
        &self,
        binding: &TargetBinding,
        req: &PrepareRepo,
    ) -> Result<Seeded, PrepareRefusal> {
        let checkout = self.checkout(req.repo)?;
        let channel = (self.channels)(binding, req.run)?;
        let seed_req = SeedRequest {
            repo: checkout.to_path_buf(),
            base_ref: format!("refs/heads/{}", req.base_branch),
            target_dir: req.target_dir.clone(),
            run_branch: req.run_branch.clone(),
            remote_url: req.remote_url.clone(),
            scratch: self.scratch.clone(),
        };
        match seed(&self.cli, channel.as_ref(), &seed_req).await {
            // P7: a seed a crash or a kill interrupted. Cleared once; a second `Occupied` is the
            // refusal.
            Err(PrepareRefusal::Occupied { .. }) => {
                clear_unfinished(channel.as_ref(), &req.target_dir).await?;
                seed(&self.cli, channel.as_ref(), &seed_req).await
            }
            // R1 F6: this run's own clone, seeded before a crash at a base this box's branch has
            // since moved past. `htui-runs/<run>/<repo>` is this run's, so it is adopted at the
            // marker's base when it holds the run branch; anything else stays refused.
            Err(PrepareRefusal::SeededOther { dir, base }) => {
                match adopt_own(channel.as_ref(), &req.target_dir, &req.run_branch, &base).await? {
                    Some(adopted) => Ok(adopted),
                    None => Err(PrepareRefusal::SeededOther { dir, base }),
                }
            }
            other => other,
        }
    }

    async fn collect_with(
        &self,
        binding: &TargetBinding,
        req: &CollectRepo,
    ) -> Result<CollectOutcome, CollectRefusal> {
        let checkout = self.checkout(req.repo)?;
        let channel = (self.channels)(binding, req.run)?;
        let collect_req = CollectRequest {
            repo: checkout.to_path_buf(),
            target_dir: req.target_dir.clone(),
            run_branch: req.run_branch.clone(),
            base: req.base.clone(),
            local_branch: req.local_branch.clone(),
            extra_confirm_paths: req.extra_confirm_paths.clone(),
            scratch: self.scratch.clone(),
            cap: self.cap,
            consent: req.consent.clone(),
        };
        collect(&self.cli, channel.as_ref(), &collect_req).await
    }
}

impl TargetOps for ChannelTargets {
    fn clone_path(&self, binding: &TargetBinding, dir: &str) -> PathBuf {
        (self.root)(binding).join(dir)
    }

    fn prepare<'a>(
        &'a self,
        binding: &'a TargetBinding,
        req: &'a PrepareRepo,
    ) -> OpsFuture<'a, Result<Seeded, PrepareRefusal>> {
        Box::pin(self.prepare_with(binding, req))
    }

    fn collect<'a>(
        &'a self,
        binding: &'a TargetBinding,
        req: &'a CollectRepo,
    ) -> OpsFuture<'a, Result<CollectOutcome, CollectRefusal>> {
        Box::pin(self.collect_with(binding, req))
    }

    fn open<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
    ) -> OpsFuture<'a, Result<(), String>> {
        match &self.host {
            Some(host) => host.open(binding, run),
            None => Box::pin(std::future::ready(Ok(()))),
        }
    }

    /// Drops `run`'s place and removes its snapshots (`<scratch>/snapshots/<run>`, P29b) first,
    /// whatever the host answers: the run is over on this box. A snapshot directory that cannot
    /// be removed is warned about, never the answer: the target's place still goes.
    fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, Result<(), String>> {
        self.places_held().remove(&run);
        let snapshots = snapshots_dir(&self.scratch, run);
        let host = self.host.as_ref().map(|host| host.release(run));
        Box::pin(async move {
            if let Err(err) = tokio::fs::remove_dir_all(&snapshots).await
                && err.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(dir = %snapshots.display(), %err, "a run's snapshots could not be removed");
            }
            match host {
                Some(release) => release.await,
                None => Ok(()),
            }
        })
    }

    fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>> {
        match &self.host {
            Some(host) => host.held(),
            None => Box::pin(std::future::ready(Ok(Vec::new()))),
        }
    }

    /// Always `Some`, the stand-in's included: its sessions run on this box with no decorator
    /// (the host gives none), because its paths are this box's.
    fn place<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
        repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, Result<Option<RunPlace>, String>> {
        Box::pin(std::future::ready(
            self.place_of(binding, run, repos).map(Some),
        ))
    }

    /// The held place, else one kept by nobody whose session the host is never asked for (no
    /// relay is bound for a release).
    fn place_held<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
        repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, Result<Option<RunPlace>, String>> {
        Box::pin(std::future::ready(
            self.place_held_of(binding, run, repos).map(Some),
        ))
    }

    /// The host's answer now (none without a host), whatever the place was made with.
    fn session(&self, run: RunId, place: &RunPlace) -> Option<TargetSession> {
        let _ = place;
        self.host.as_ref().and_then(|host| host.session(run))
    }
}
