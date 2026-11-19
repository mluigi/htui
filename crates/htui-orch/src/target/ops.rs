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

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use htui_agent::target_channel::{ChannelError, TargetChannel};
use htui_core::model::{RepoId, RunId, TargetBinding};

use crate::isolate::IsolateError;
use crate::isolate::git::Cli;
use crate::target::collect::{
    COLLECT_CAP, CollectOutcome, CollectRefusal, CollectRequest, Consent, collect,
};
use crate::target::seed::{
    PrepareRefusal, RUNS_DIR, SeedRequest, Seeded, adopt_own, clear_unfinished, seed,
};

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
}

impl fmt::Debug for ChannelTargets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChannelTargets")
            .field("cli", &self.cli)
            .field("checkouts", &self.checkouts)
            .field("scratch", &self.scratch)
            .field("cap", &self.cap)
            .field("host", &self.host)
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
        }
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

    fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, Result<(), String>> {
        match &self.host {
            Some(host) => host.release(run),
            None => Box::pin(std::future::ready(Ok(()))),
        }
    }

    fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>> {
        match &self.host {
            Some(host) => host.held(),
            None => Box::pin(std::future::ready(Ok(Vec::new()))),
        }
    }
}
