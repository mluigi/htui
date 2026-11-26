//! MOD-131 M1: an ssh target's [`TargetOps`]: [`ChannelTargets`] over
//! one [`SshHost`] (plan P10), [`docker`](super::docker)'s twin.
//!
//! Every run gets a directory of its own, `htui-runs/<run>`, under the remote's login directory,
//! where MOD-132's relative `htui-runs/<run>/<repo>` resolves: the channel factory answers
//! [`SshHost::channel_for`], whose every exec starts there (plan P3), and the run root is the
//! login directory as [`SshHost::home_of`] answers it, so
//! [`TargetOps::clone_path`] answers the absolute path on the
//! remote the bound box records. The host is the [`RunHost`]: `open` makes the run's directory
//! and marker, `release` removes them, `held` lists the runs this process opened and, with
//! sessions, those of this server it found on a remote (plan P28).
//!
//! MOD-131 M2 (plan P24, P29): with [`SshSessions`] the host also gives each run's sessions
//! their place ([`RunHost::session`]): the run's agents run on the remote through the helper
//! uploaded there, and reach htui's tools through a forward of this box's relay.
//! [`SshProductionHost`] is a worker's ssh side built this way, kept across its repo-map rebuilds
//! and reading its helper only at the first open of an ssh run, or [`UnreachableTargets`] when
//! this box cannot run them.
//!
//! MOD-131 M3 (plan P44): [`SshProductionHost`] also holds the worker's ssh_docker side
//! ([`SshProductionHost::docker_targets`]), a second lazy host over the same client and
//! [`SshSessions`], made at the first open of an ssh_docker run
//! ([`ssh_docker`](super::ssh_docker)).

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use htui_agent::placement::TargetSession;
use htui_agent::ssh::channel::SshChannel;
use htui_agent::ssh::cli::SshCli;
use htui_agent::ssh::host::{HelperBinary, LOCAL_PREFIX, SshHost, SshSessions};
use htui_agent::ssh::{SshDest, SshLocator, ssh_not_linux};
use htui_agent::target_channel::{ChannelError, TargetChannel};
use htui_core::model::{BoxId, RepoId, RunId, TargetBinding};

use super::docker::{SESSIONS_DIR, UnreachableTargets, relay_source};
use super::ops::{ChannelTargets, OpsFuture, RunHost, TargetOps};
use super::ssh_docker::{LazySshDockerHost, lazy_docker_targets};
use crate::isolate::git::Cli;
use crate::tools::ToolHost;

/// Where [`production_ssh_targets`] finds the ssh client: [`SshHost::on_this_box`]'s, kept on
/// this path for its callers.
pub use htui_agent::ssh::host::SshProgram;

impl RunHost for SshHost {
    /// [`SshHost::open`].
    fn open<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
    ) -> OpsFuture<'a, Result<(), String>> {
        Box::pin(SshHost::open(self, binding, run))
    }

    /// [`SshHost::release`].
    fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, Result<(), String>> {
        Box::pin(SshHost::release(self, run))
    }

    /// [`SshHost::held`].
    fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>> {
        Box::pin(std::future::ready(Ok(SshHost::held(self))))
    }

    /// [`SshHost::session`]: a place on the run's remote with [`SshSessions`], else `None` (M1's
    /// host, whose sessions run on this box).
    fn session(&self, run: RunId) -> Option<TargetSession> {
        SshHost::session(self, run)
    }
}

/// [`ChannelTargets`] over `host`: each target's channel is [`SshHost::channel_for`], the run
/// root is the target's login directory ([`SshHost::home_of`]), and `host` is the [`RunHost`]
/// the lifecycle goes to. `cli`, `checkouts` and `scratch` are [`ChannelTargets::new`]'s.
///
/// A target this host has not opened has the empty path as its root, so its places answer
/// relative paths, which resolve in the login directory where every exec of the channel starts.
/// The engine reads such a root: [`TargetOps::place_held`]
/// makes a place for a release **without** an open (a run this process never opened, as after a
/// restart), and it must neither panic nor reach the remote to answer.
#[must_use]
pub fn ssh_targets(
    host: Arc<SshHost>,
    cli: Cli,
    checkouts: BTreeMap<RepoId, PathBuf>,
    scratch: PathBuf,
) -> ChannelTargets {
    let channels = Arc::clone(&host);
    let roots = Arc::clone(&host);
    ChannelTargets::new(
        Box::new(move |binding, _| {
            channels
                .channel_for(binding)
                .map(|channel| Arc::new(channel) as Arc<dyn TargetChannel>)
        }),
        cli,
        checkouts,
        scratch,
        move |binding| {
            roots
                .home_of(binding.target.id)
                .map_or_else(PathBuf::new, PathBuf::from)
        },
    )
    .with_host(host)
}

/// What [`SshProductionHost::on_this_box`] builds a worker's ssh side from (MOD-131 P29).
#[derive(Debug, Clone)]
pub struct SshProductionTargets {
    /// This box: the `driver` of every run marker it writes.
    pub box_id: BoxId,
    /// This server (database or in-memory store): the `server` of every run marker it writes and
    /// finds.
    pub server_id: String,
    /// This box's hostname, which names it when a target cannot be reached from it (D1).
    pub driver: String,
    /// An absolute directory on this box for bundles, quarantines, snapshots and (under
    /// [`SESSIONS_DIR`]) each run's own directory.
    pub scratch: PathBuf,
    /// The tool host whose listener each session's forward reaches; `None` forwards none.
    pub tools: Option<Arc<dyn ToolHost>>,
    /// The ssh client.
    pub ssh: SshProgram,
    /// The helper uploaded to each target; `None` is this process's own executable.
    pub helper: Option<PathBuf>,
}

/// MOD-131 P29: a worker's ssh targets over `checkouts` (this box's checkout per repo, the
/// seed's source and the collect's destination): [`SshProductionHost::on_this_box`]'s
/// [`targets`](SshProductionHost::targets), for a caller that builds them once. A worker keeps
/// the [`SshProductionHost`] instead, across its repo-map rebuilds.
pub async fn production_ssh_targets(
    parts: SshProductionTargets,
    checkouts: BTreeMap<RepoId, PathBuf>,
) -> Arc<dyn TargetOps> {
    SshProductionHost::on_this_box(parts)
        .await
        .targets(checkouts)
}

/// MOD-131 P29 (review O-M1, O-M2): this box's ssh side for one server, which a worker builds
/// once and keeps across its repo-map rebuilds: each [`targets`](Self::targets) is
/// [`ssh_targets`]' wrapper over the same [`SshHost`], so the runs it opened or found on a
/// remote, and each target's login directory and helper, outlive a rebuild, and a release after
/// one still reaches the run's remote. MOD-131 M3 (plan P44): each
/// [`docker_targets`](Self::docker_targets) is
/// [`ssh_docker_targets`](super::ssh_docker::ssh_docker_targets)' wrapper over the same
/// [`SshDockerHost`](htui_agent::ssh::docker::SshDockerHost), whose own [`SshHost`] has the same
/// client and [`SshSessions`].
///
/// The hosts have [`SshSessions`] (the relay over `parts.tools`, the run directories under
/// `<scratch>/`[`SESSIONS_DIR`], `parts.driver` as this box's name) and each is made at the first
/// open of a run of its kind: only then is its helper (`parts.helper`, or this process's own
/// executable, [`HelperBinary::this_binary`]) read and hashed, once per host, so a box that never
/// opens an ssh or ssh_docker run never reads it. A helper that cannot be read is every open's
/// refusal ([`no_helper`](htui_agent::docker::no_helper)). A box that cannot run ssh targets at
/// all gets [`UnreachableTargets`] on both sides saying why: not Linux ([`ssh_not_linux`]), no ssh
/// client ([`no_ssh_cli`](htui_agent::ssh::no_ssh_cli)), or no usable `git`.
#[derive(Debug, Clone)]
pub struct SshProductionHost {
    /// The lazy hosts, or why this box cannot run ssh targets.
    side: Result<LazySides, String>,
    /// [`SshProductionTargets::scratch`].
    scratch: PathBuf,
}

/// The two lazy hosts of an [`SshProductionHost`].
#[derive(Debug, Clone)]
struct LazySides {
    ssh: Arc<LazySshHost>,
    ssh_docker: Arc<LazySshDockerHost>,
}

impl SshProductionHost {
    /// This box's ssh side for `parts.server_id`: the ssh client looked for and `git` located
    /// now, the helper not read yet.
    pub async fn on_this_box(parts: SshProductionTargets) -> Self {
        let scratch = parts.scratch.clone();
        Self {
            side: Self::side(parts).await,
            scratch,
        }
    }

    /// [`on_this_box`](Self::on_this_box)'s steps, in order; `Err` is the sentence.
    async fn side(parts: SshProductionTargets) -> Result<LazySides, String> {
        if !cfg!(target_os = "linux") {
            return Err(ssh_not_linux());
        }
        let cli = match parts.ssh {
            SshProgram::At(cli) => cli,
            SshProgram::OnPath(env) => SshCli::locate(&env).await.map_err(|err| err.to_string())?,
        };
        let git = tokio::task::spawn_blocking(Cli::locate)
            .await
            .map_err(|err| format!("git could not be looked for: {err}"))?
            .map_err(|err| err.to_string())?;
        let parts = Arc::new(SshParts {
            cli,
            box_id: parts.box_id,
            server_id: parts.server_id,
            sessions: SshSessions {
                relay: parts.tools.map(relay_source),
                run_dirs: parts.scratch.join(SESSIONS_DIR),
                driver: parts.driver,
            },
            helper: parts.helper,
            git,
        });
        Ok(LazySides {
            ssh: Arc::new(LazySshHost {
                parts: Arc::clone(&parts),
                host: tokio::sync::OnceCell::new(),
                hashes: AtomicUsize::new(0),
            }),
            ssh_docker: Arc::new(LazySshDockerHost::new(parts)),
        })
    }

    /// The ssh targets over `checkouts` on this side's host: [`ssh_targets`]' wrapper, or
    /// [`UnreachableTargets`] saying why this box cannot run them.
    #[must_use]
    pub fn targets(&self, checkouts: BTreeMap<RepoId, PathBuf>) -> Arc<dyn TargetOps> {
        match &self.side {
            Ok(sides) => Arc::new(lazy_targets(
                Arc::clone(&sides.ssh),
                checkouts,
                self.scratch.clone(),
            )),
            Err(why) => Arc::new(UnreachableTargets { why: why.clone() }),
        }
    }

    /// MOD-131 M3 (plan P44): the ssh_docker targets over `checkouts` on this side's
    /// ssh_docker host: [`ssh_docker_targets`](super::ssh_docker::ssh_docker_targets)' wrapper,
    /// or [`UnreachableTargets`] with the same sentence as [`targets`](Self::targets)' when this
    /// box cannot run ssh targets.
    #[must_use]
    pub fn docker_targets(&self, checkouts: BTreeMap<RepoId, PathBuf>) -> Arc<dyn TargetOps> {
        match &self.side {
            Ok(sides) => Arc::new(lazy_docker_targets(
                Arc::clone(&sides.ssh_docker),
                checkouts,
                self.scratch.clone(),
            )),
            Err(why) => Arc::new(UnreachableTargets { why: why.clone() }),
        }
    }

    /// How many times this side read and hashed its helper (review O-M1's test hook), both hosts
    /// counted: 0 until the first open of an ssh or ssh_docker run, then 1 per host that opened
    /// one.
    #[must_use]
    pub fn helper_hashes(&self) -> usize {
        self.side.as_ref().map_or(0, |sides| {
            sides.ssh.hashes.load(Ordering::SeqCst) + sides.ssh_docker.hashes.load(Ordering::SeqCst)
        })
    }
}

/// [`ssh_targets`] over a [`LazySshHost`]: a target's channel needs only the client, and its run
/// root is its login directory once an open asked it, else the empty path (as [`ssh_targets`]'
/// is for a target its host has not opened).
fn lazy_targets(
    host: Arc<LazySshHost>,
    checkouts: BTreeMap<RepoId, PathBuf>,
    scratch: PathBuf,
) -> ChannelTargets {
    let cli = host.parts.git.clone();
    let channels = Arc::clone(&host);
    let roots = Arc::clone(&host);
    ChannelTargets::new(
        Box::new(move |binding, _| {
            channels
                .channel_for(binding)
                .map(|channel| Arc::new(channel) as Arc<dyn TargetChannel>)
        }),
        cli,
        checkouts,
        scratch,
        move |binding| {
            roots
                .built()
                .and_then(|host| host.home_of(binding.target.id))
                .map_or_else(PathBuf::new, PathBuf::from)
        },
    )
    .with_host(host)
}

/// What a worker's lazy ssh and ssh_docker hosts are made of: one client, one [`SshSessions`],
/// one helper path, one `git`.
pub(super) struct SshParts {
    pub(super) cli: SshCli,
    box_id: BoxId,
    server_id: String,
    sessions: SshSessions,
    /// The helper's path; `None` is this process's own executable.
    helper: Option<PathBuf>,
    /// `git` on this box, located once.
    pub(super) git: Cli,
}

impl fmt::Debug for SshParts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SshParts")
            .field("cli", &self.cli)
            .field("box_id", &self.box_id)
            .field("server_id", &self.server_id)
            .field("helper", &self.helper)
            .finish_non_exhaustive()
    }
}

impl SshParts {
    /// An [`SshHost`] with these [`SshSessions`], its helper read and hashed (on the blocking
    /// pool) now.
    pub(super) async fn ssh_host(&self) -> Result<SshHost, String> {
        let helper = match &self.helper {
            None => HelperBinary::this_binary().await?,
            Some(path) => HelperBinary::at(path.clone()).await?,
        };
        Ok(SshHost::new(
            self.cli.clone(),
            self.box_id,
            self.server_id.clone(),
            helper,
        )
        .with_sessions(self.sessions.clone()))
    }

    /// Removes `run`'s own directory on this box, which a process before this one may have left
    /// (as [`SshHost::release`] removes it for a run it never opened); a failure is only warned
    /// about.
    pub(super) async fn remove_local_dir(&self, run: RunId) {
        let here = self.sessions.run_dirs.join(format!("{LOCAL_PREFIX}{run}"));
        let removed = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(here))
            .await
            .unwrap_or_else(|error| Err(std::io::Error::other(error)));
        if let Err(error) = removed
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(
                %run,
                %error,
                "a released run's directory on this box could not be removed"
            );
        }
    }
}

/// An [`SshHost`] with [`SshSessions`] made at its first open, when its helper is read and hashed
/// (review O-M1); before that it holds no run.
struct LazySshHost {
    parts: Arc<SshParts>,
    /// The host, or the helper's refusal: made once.
    host: tokio::sync::OnceCell<Result<SshHost, String>>,
    /// How many times the helper was read and hashed.
    hashes: AtomicUsize,
}

impl fmt::Debug for LazySshHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LazySshHost")
            .field("parts", &self.parts)
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}

impl LazySshHost {
    /// The host, made now if it is not yet: its helper read and hashed (on the blocking pool)
    /// once, whatever the answer.
    async fn host(&self) -> Result<&SshHost, String> {
        self.host
            .get_or_init(|| async {
                self.hashes.fetch_add(1, Ordering::SeqCst);
                self.parts.ssh_host().await
            })
            .await
            .as_ref()
            .map_err(Clone::clone)
    }

    /// The host, when it was made.
    fn built(&self) -> Option<&SshHost> {
        self.host.get().and_then(|host| host.as_ref().ok())
    }

    /// [`SshHost::channel_for`]'s channel: it reads nothing of the host but the client, so a
    /// place made before any open (a release after a restart) has one too.
    fn channel_for(&self, binding: &TargetBinding) -> Result<SshChannel, ChannelError> {
        let locator = SshLocator::of(&binding.target).map_err(ChannelError::Unreachable)?;
        Ok(SshChannel::new(
            self.parts.cli.clone(),
            SshDest::from(locator),
            ".".to_owned(),
        ))
    }
}

impl RunHost for LazySshHost {
    /// [`SshHost::open`], the host made first.
    fn open<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
    ) -> OpsFuture<'a, Result<(), String>> {
        Box::pin(async move { self.host().await?.open(binding, run).await })
    }

    /// [`SshHost::release`] once the host was made. Before, this host put nothing of the run on
    /// a remote: only the run's own directory here, which a process before this one may have
    /// left, goes, as [`SshHost::release`] removes it for a run it never opened.
    fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if let Some(host) = self.built() {
                return host.release(run).await;
            }
            self.parts.remove_local_dir(run).await;
            Ok(())
        })
    }

    /// [`SshHost::held`] once the host was made; empty before.
    fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>> {
        Box::pin(std::future::ready(Ok(self
            .built()
            .map(SshHost::held)
            .unwrap_or_default())))
    }

    /// [`SshHost::session`] once the host was made; `None` before.
    fn session(&self, run: RunId) -> Option<TargetSession> {
        self.built().and_then(|host| host.session(run))
    }
}
