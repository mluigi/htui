//! MOD-131 M1: an ssh target's [`TargetOps`]: [`ChannelTargets`] over
//! one [`SshHost`] (plan P10), [`docker`](super::docker)'s twin.
//!
//! Every run gets a directory of its own, `htui-runs/<run>`, under the remote's login directory,
//! where MOD-132's relative `htui-runs/<run>/<repo>` resolves: the channel factory answers
//! [`SshHost::channel_for`], whose every exec starts there (plan P3), and the run root is the
//! login directory as [`SshHost::home_of`] answers it, so
//! [`TargetOps::clone_path`] answers the absolute path on the
//! remote the bound box records. The host is the [`RunHost`]: `open` makes the run's directory
//! and marker, `release` removes them, `held` lists the runs this process opened.
//!
//! MOD-131 M2 (plan P24, P29): with [`SshSessions`] the host also gives each run's sessions
//! their place ([`RunHost::session`]): the run's agents run on the remote through the helper
//! uploaded there, and reach htui's tools through a forward of this box's relay.
//! [`production_ssh_targets`] builds a worker's ssh targets this way, or [`UnreachableTargets`]
//! when this box cannot run them.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use htui_agent::placement::TargetSession;
use htui_agent::ssh::host::{SshHost, SshSessions};
use htui_agent::target_channel::TargetChannel;
use htui_core::model::{BoxId, RepoId, RunId, TargetBinding};

use super::docker::{SESSIONS_DIR, UnreachableTargets, relay_source};
use super::ops::{ChannelTargets, OpsFuture, RunHost, TargetOps};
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

/// What [`production_ssh_targets`] builds a worker's ssh targets from (MOD-131 P29).
#[derive(Debug, Clone)]
pub struct SshProductionTargets {
    /// This box: the `driver` of every run marker it writes.
    pub box_id: BoxId,
    /// This server (database or in-memory store): the `server` of every run marker it writes and
    /// finds.
    pub server_id: String,
    /// This box's hostname, which names it when a target cannot be reached from it (D1).
    pub driver: String,
    /// This box's checkout per repo: the seed's source and the collect's destination.
    pub checkouts: BTreeMap<RepoId, PathBuf>,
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

/// MOD-131 P29: a worker's ssh targets: [`ssh_targets`] over an [`SshHost`] with
/// [`SshSessions`] (the relay over `parts.tools`, the run directories under
/// `<scratch>/`[`SESSIONS_DIR`], `parts.driver` as this box's name), its helper `parts.helper` or
/// this process's own executable. A box that cannot run them gets [`UnreachableTargets`] saying
/// why: not Linux ([`ssh_not_linux`](htui_agent::ssh::ssh_not_linux)), no ssh client
/// ([`no_ssh_cli`](htui_agent::ssh::no_ssh_cli)), no helper
/// ([`no_helper`](htui_agent::docker::no_helper)), or no usable `git`.
pub async fn production_ssh_targets(parts: SshProductionTargets) -> Arc<dyn TargetOps> {
    match production_parts(parts).await {
        Ok(targets) => Arc::new(targets),
        Err(why) => Arc::new(UnreachableTargets { why }),
    }
}

/// [`production_ssh_targets`]' steps, in order; `Err` is the sentence.
async fn production_parts(parts: SshProductionTargets) -> Result<ChannelTargets, String> {
    let host = SshHost::on_this_box(parts.box_id, parts.server_id, parts.ssh, parts.helper).await?;
    let git = tokio::task::spawn_blocking(Cli::locate)
        .await
        .map_err(|err| format!("git could not be looked for: {err}"))?
        .map_err(|err| err.to_string())?;
    let host = host.with_sessions(SshSessions {
        relay: parts.tools.map(relay_source),
        run_dirs: parts.scratch.join(SESSIONS_DIR),
        driver: parts.driver,
    });
    Ok(ssh_targets(
        Arc::new(host),
        git,
        parts.checkouts,
        parts.scratch,
    ))
}
