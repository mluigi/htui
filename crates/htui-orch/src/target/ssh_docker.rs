//! MOD-131 M3 (plan P44): an `ssh_docker` target's [`TargetOps`](super::ops::TargetOps):
//! [`ChannelTargets`] over one [`SshDockerHost`], the twin of [`docker`](super::docker) and
//! [`ssh`](super::ssh).
//!
//! Every run gets a container of its own, `htui-run-<run>`, on the remote machine's docker, whose
//! run volume holds the clone at [`RUN_ROOT`], as a docker target's does; the channel factory
//! answers [`SshDockerHost::channel`] into it, through the remote's docker CLI over this box's
//! `ssh`, so MOD-132's relative `htui-runs/<run>/<repo>` resolves under [`RUN_ROOT`] and
//! [`TargetOps::clone_path`](super::ops::TargetOps::clone_path) answers the absolute path inside
//! the container the container box records. The host is the [`RunHost`]: `open` makes the run's
//! place on the remote machine and its container there, `release` removes both, `held` lists the
//! runs this process opened and those of this server it found on an opened target's docker, and
//! each session's place is the run's container ([`SshDockerHost::session`]).
//!
//! A worker's ssh_docker side
//! ([`SshProductionHost::docker_targets`](super::ssh::SshProductionHost::docker_targets)) makes
//! its [`SshDockerHost`] at its first open, when its helper is read.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use htui_agent::docker::channel::DockerChannel;
use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::{RUN_ROOT, run_name};
use htui_agent::placement::TargetSession;
use htui_agent::ssh::docker::SshDockerHost;
use htui_agent::ssh::{SshDest, SshLocator};
use htui_agent::target_channel::{ChannelError, TargetChannel};
use htui_core::model::{RepoId, RunId, TargetBinding};

use super::ops::{ChannelTargets, OpsFuture, RunHost};
use super::ssh::SshParts;
use crate::isolate::git::Cli;

impl RunHost for SshDockerHost {
    /// [`SshDockerHost::open`].
    fn open<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
    ) -> OpsFuture<'a, Result<(), String>> {
        Box::pin(SshDockerHost::open(self, binding, run))
    }

    /// [`SshDockerHost::release`].
    fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, Result<(), String>> {
        Box::pin(SshDockerHost::release(self, run))
    }

    /// [`SshDockerHost::held`].
    fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>> {
        Box::pin(SshDockerHost::held(self))
    }

    /// [`SshDockerHost::session`]: a place in the run's container once the run opened.
    fn session(&self, run: RunId) -> Option<TargetSession> {
        SshDockerHost::session(self, run)
    }
}

/// [`ChannelTargets`] over `host`: each run's channel is [`SshDockerHost::channel`] into its own
/// container, the run root is [`RUN_ROOT`], and `host` is the [`RunHost`] the lifecycle goes to.
/// `cli`, `checkouts` and `scratch` are [`ChannelTargets::new`]'s.
#[must_use]
pub fn ssh_docker_targets(
    host: Arc<SshDockerHost>,
    cli: Cli,
    checkouts: BTreeMap<RepoId, PathBuf>,
    scratch: PathBuf,
) -> ChannelTargets {
    let channels = Arc::clone(&host);
    ChannelTargets::new(
        Box::new(move |binding, run| {
            channels
                .channel(binding, run)
                .map(|channel| Arc::new(channel) as Arc<dyn TargetChannel>)
        }),
        cli,
        checkouts,
        scratch,
        |_| PathBuf::from(RUN_ROOT),
    )
    .with_host(host)
}

/// [`ssh_docker_targets`] over a [`LazySshDockerHost`]: a run's channel needs only the client.
pub(super) fn lazy_docker_targets(
    host: Arc<LazySshDockerHost>,
    checkouts: BTreeMap<RepoId, PathBuf>,
    scratch: PathBuf,
) -> ChannelTargets {
    let cli = host.parts.git.clone();
    let channels = Arc::clone(&host);
    ChannelTargets::new(
        Box::new(move |binding, run| {
            channels
                .channel(binding, run)
                .map(|channel| Arc::new(channel) as Arc<dyn TargetChannel>)
        }),
        cli,
        checkouts,
        scratch,
        |_| PathBuf::from(RUN_ROOT),
    )
    .with_host(host)
}

/// An [`SshDockerHost`] over an `SshHost` of its own with the worker's `SshSessions`, made at
/// its first open, when its helper is read and hashed (review O-M1); before that it holds no
/// run.
pub(super) struct LazySshDockerHost {
    /// What the worker's ssh side is made of, shared with its ssh host.
    pub(super) parts: Arc<SshParts>,
    /// The host, or the helper's refusal: made once.
    host: tokio::sync::OnceCell<Result<SshDockerHost, String>>,
    /// How many times the helper was read and hashed.
    pub(super) hashes: AtomicUsize,
}

impl fmt::Debug for LazySshDockerHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LazySshDockerHost")
            .field("parts", &self.parts)
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}

impl LazySshDockerHost {
    /// The host over `parts`, not made yet.
    pub(super) fn new(parts: Arc<SshParts>) -> Self {
        Self {
            parts,
            host: tokio::sync::OnceCell::new(),
            hashes: AtomicUsize::new(0),
        }
    }

    /// The host, made now if it is not yet: its helper read and hashed once, whatever the
    /// answer.
    async fn host(&self) -> Result<&SshDockerHost, String> {
        self.host
            .get_or_init(|| async {
                self.hashes.fetch_add(1, Ordering::SeqCst);
                self.parts.ssh_host().await.map(SshDockerHost::new)
            })
            .await
            .as_ref()
            .map_err(Clone::clone)
    }

    /// The host, when it was made.
    fn built(&self) -> Option<&SshDockerHost> {
        self.host.get().and_then(|host| host.as_ref().ok())
    }

    /// [`SshDockerHost::channel`]'s channel: it reads nothing of the host but the client, so a
    /// place made before any open (a release after a restart) has one too.
    fn channel(&self, binding: &TargetBinding, run: RunId) -> Result<DockerChannel, ChannelError> {
        let locator = SshLocator::of(&binding.target).map_err(ChannelError::Unreachable)?;
        Ok(DockerChannel::new(
            DockerCli::over_ssh(self.parts.cli.clone(), SshDest::from(locator)),
            run_name(run),
            RUN_ROOT.to_owned(),
        ))
    }
}

impl RunHost for LazySshDockerHost {
    /// [`SshDockerHost::open`], the host made first.
    fn open<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
    ) -> OpsFuture<'a, Result<(), String>> {
        Box::pin(async move { self.host().await?.open(binding, run).await })
    }

    /// [`SshDockerHost::release`] once the host was made. Before, this host made nothing of the
    /// run: only the run's own directory here, which a process before this one may have left,
    /// goes.
    fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if let Some(host) = self.built() {
                return host.release(run).await;
            }
            self.parts.remove_local_dir(run).await;
            Ok(())
        })
    }

    /// [`SshDockerHost::held`] once the host was made; empty before.
    fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>> {
        Box::pin(async move {
            match self.built() {
                Some(host) => host.held().await,
                None => Ok(Vec::new()),
            }
        })
    }

    /// [`SshDockerHost::session`] once the host was made; `None` before.
    fn session(&self, run: RunId) -> Option<TargetSession> {
        self.built().and_then(|host| host.session(run))
    }
}
