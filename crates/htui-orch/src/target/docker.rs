//! MOD-44 M1: a docker target's [`TargetOps`]: [`ChannelTargets`] over
//! one [`DockerHost`] (plan P2, P10).
//!
//! Every run gets a container of its own, `htui-run-<run>`, whose run volume holds the clone at
//! [`RUN_ROOT`]. The channel factory answers the run's container, so MOD-132's relative
//! `htui-runs/<run>/<repo>` resolves under [`RUN_ROOT`] (every exec carries `-w`), and
//! [`TargetOps::clone_path`] answers the absolute path inside
//! the container the child box records. The host is the [`RunHost`]: `open` makes the container
//! exist and run, `release` removes it and its volume, `held` lists the runs this box still has
//! containers or volumes for.
//!
//! MOD-44 M2 (plan P24, P32): with [`SessionMounts`] the host also gives each run's sessions
//! their place ([`RunHost::session`]): the run's agents run in its container, and reach htui's
//! tools through the relay socket the container mounts. [`production_targets`] builds a worker's
//! docker targets this way, or [`UnreachableTargets`] when this box cannot run them.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use htui_agent::docker::RUN_ROOT;
use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::container::{DockerHost, HostUser, RelaySource, SessionMounts};
use htui_agent::placement::TargetSession;
use htui_agent::probe::ProbeEnv;
use htui_agent::target_channel::{ChannelError, TargetChannel};
use htui_core::model::{BoxId, RepoId, RunId, TargetBinding};

use super::collect::{CollectOutcome, CollectRefusal};
use super::ops::{
    ChannelTargets, CollectRepo, OpsFuture, PlaceRepo, PrepareRepo, RunHost, RunPlace, TargetOps,
};
use super::seed::{PrepareRefusal, Seeded};
use crate::isolate::git::Cli;
use crate::tools::ToolHost;

/// The directory under a worker's targets scratch that holds each run's own directory (mounted
/// in its container for its sessions' CLI configs, MOD-44 P24).
pub const SESSIONS_DIR: &str = "sessions";

impl RunHost for DockerHost {
    /// [`DockerHost::ensure_run`].
    fn open<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
    ) -> OpsFuture<'a, Result<(), String>> {
        Box::pin(self.ensure_run(binding, run))
    }

    /// [`DockerHost::remove_run`].
    fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, Result<(), String>> {
        Box::pin(self.remove_run(run))
    }

    /// [`DockerHost::held_runs`].
    fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>> {
        Box::pin(self.held_runs())
    }

    /// [`DockerHost::session`]: the run's container with [`SessionMounts`], else `None` (M1's
    /// host, whose sessions run on this box).
    fn session(&self, run: RunId) -> Option<TargetSession> {
        DockerHost::session(self, run)
    }
}

/// MOD-44 P24: this box's relay socket as a [`DockerHost`] reads it: `tools`'
/// [`ToolHost::relay_address`], bound on first use, its failure as a sentence.
#[must_use]
pub fn relay_source(tools: Arc<dyn ToolHost>) -> RelaySource {
    Arc::new(move || tools.relay_address().map_err(|err| err.to_string()))
}

/// [`ChannelTargets`] over `host`: each run's channel is [`DockerHost::channel`] into its own
/// container, the run root is [`RUN_ROOT`], and `host` is the [`RunHost`] the lifecycle goes
/// to. `cli`, `checkouts` and `scratch` are [`ChannelTargets::new`]'s.
#[must_use]
pub fn docker_targets(
    host: Arc<DockerHost>,
    cli: Cli,
    checkouts: BTreeMap<RepoId, PathBuf>,
    scratch: PathBuf,
) -> ChannelTargets {
    let channels = Arc::clone(&host);
    ChannelTargets::new(
        Box::new(move |_, run| Ok(Arc::new(channels.channel(run)) as Arc<dyn TargetChannel>)),
        cli,
        checkouts,
        scratch,
        |_| PathBuf::from(RUN_ROOT),
    )
    .with_host(host)
}

/// Where [`production_targets`] finds the docker CLI.
#[derive(Debug, Clone)]
pub enum DockerProgram {
    /// This CLI: a test's fake, or a docker that is not on the `PATH`.
    At(DockerCli),
    /// `docker` on this environment's `PATH` ([`DockerCli::locate`]).
    OnPath(ProbeEnv),
}

/// What [`production_targets`] builds a worker's docker targets from (MOD-44 P32).
#[derive(Debug, Clone)]
pub struct ProductionTargets {
    /// This box: the box label on every container and volume it makes.
    pub box_id: BoxId,
    /// This server (database or in-memory store): the server label on every run container and
    /// volume it makes and sweeps ([`LABEL_SERVER`](htui_agent::docker::LABEL_SERVER)).
    pub server_id: String,
    /// This box's checkout per repo: the seed's source and the collect's destination.
    pub checkouts: BTreeMap<RepoId, PathBuf>,
    /// An absolute directory on this box for bundles, quarantines, snapshots and (under
    /// [`SESSIONS_DIR`]) each run's own directory.
    pub scratch: PathBuf,
    /// The tool host whose listener a run's container mounts as its relay; `None` mounts none.
    pub tools: Option<Arc<dyn ToolHost>>,
    /// The docker CLI.
    pub docker: DockerProgram,
}

/// MOD-44 P32: a worker's docker targets: [`docker_targets`] over a [`DockerHost`] with
/// [`SessionMounts`] (the relay over `parts.tools`, the run directories under
/// `<scratch>/`[`SESSIONS_DIR`]), its helper this process's own executable, canonical, its user
/// this process's. A box that cannot run them gets [`UnreachableTargets`] saying why: not Linux
/// ([`not_linux`](htui_agent::docker::not_linux)), no docker CLI
/// ([`no_docker_cli`](htui_agent::docker::no_docker_cli)), no helper ([`no_helper`]), or no
/// usable `git`.
pub async fn production_targets(parts: ProductionTargets) -> Arc<dyn TargetOps> {
    match production_parts(parts).await {
        Ok(targets) => Arc::new(targets),
        Err(why) => Arc::new(UnreachableTargets { why }),
    }
}

/// [`production_targets`]' steps, in order; `Err` is the sentence.
async fn production_parts(parts: ProductionTargets) -> Result<ChannelTargets, String> {
    let user = HostUser::current()?;
    let cli = match parts.docker {
        DockerProgram::At(cli) => cli,
        DockerProgram::OnPath(env) => DockerCli::locate(&env)
            .await
            .map_err(|err| err.to_string())?,
    };
    // A daemon answers `/proc/<pid>/exe` as a `(deleted)` path once its binary is replaced, so
    // the helper is resolved now, while it is the binary this process runs.
    let helper = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|err| no_helper(&err.to_string()))?;
    let git = tokio::task::spawn_blocking(Cli::locate)
        .await
        .map_err(|err| format!("git could not be looked for: {err}"))?
        .map_err(|err| err.to_string())?;
    let host = DockerHost::new(cli, parts.box_id, parts.server_id, user, helper).with_sessions(
        SessionMounts {
            relay: parts.tools.map(relay_source),
            run_dirs: parts.scratch.join(SESSIONS_DIR),
        },
    );
    Ok(docker_targets(
        Arc::new(host),
        git,
        parts.checkouts,
        parts.scratch,
    ))
}

/// This process's own executable, which a run's container mounts as its helper, could not be
/// found; `detail` says why.
#[must_use]
pub fn no_helper(detail: &str) -> String {
    format!(
        "htui cannot find its own executable to mount in a run's container ({detail}): docker \
         targets need it"
    )
}

/// MOD-44 P32: the [`TargetOps`] of a box that cannot run docker targets: `open`, `prepare`,
/// `collect` and `place` answer [`why`](Self::why); `release` and `held` have nothing to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreachableTargets {
    /// Why this box cannot run them: the sentence every refusal is.
    pub why: String,
}

impl UnreachableTargets {
    fn refused<T: Send + 'static>(&self, wrap: impl FnOnce(String) -> T) -> OpsFuture<'_, T> {
        Box::pin(std::future::ready(wrap(self.why.clone())))
    }
}

impl TargetOps for UnreachableTargets {
    /// Under [`RUN_ROOT`], as a docker target's would be.
    fn clone_path(&self, _binding: &TargetBinding, dir: &str) -> PathBuf {
        PathBuf::from(RUN_ROOT).join(dir)
    }

    fn prepare<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        _req: &'a PrepareRepo,
    ) -> OpsFuture<'a, Result<Seeded, PrepareRefusal>> {
        self.refused(|why| Err(PrepareRefusal::Channel(ChannelError::Unreachable(why))))
    }

    fn collect<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        _req: &'a CollectRepo,
    ) -> OpsFuture<'a, Result<CollectOutcome, CollectRefusal>> {
        self.refused(|why| Err(CollectRefusal::Channel(ChannelError::Unreachable(why))))
    }

    fn open<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        _run: RunId,
    ) -> OpsFuture<'a, Result<(), String>> {
        self.refused(Err)
    }

    /// `Ok`: this box made nothing to remove.
    fn release<'a>(&'a self, _run: RunId) -> OpsFuture<'a, Result<(), String>> {
        Box::pin(std::future::ready(Ok(())))
    }

    /// Empty: this box holds no container.
    fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn place<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        _run: RunId,
        _repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, Result<Option<RunPlace>, String>> {
        self.refused(Err)
    }
}
