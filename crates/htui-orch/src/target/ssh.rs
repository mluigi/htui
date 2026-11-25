//! MOD-131 M1: an ssh target's [`TargetOps`](super::ops::TargetOps): [`ChannelTargets`] over
//! one [`SshHost`] (plan P10), [`docker`](super::docker)'s twin.
//!
//! Every run gets a directory of its own, `htui-runs/<run>`, under the remote's login directory,
//! where MOD-132's relative `htui-runs/<run>/<repo>` resolves: the channel factory answers
//! [`SshHost::channel_for`], whose every exec starts there (plan P3), and the run root is the
//! login directory as [`SshHost::home_of`] answers it, so
//! [`TargetOps::clone_path`](super::ops::TargetOps::clone_path) answers the absolute path on the
//! remote the bound box records. The host is the [`RunHost`]: `open` makes the run's directory
//! and marker, `release` removes them, `held` lists the runs this process opened.
//!
//! Not in M1: wiring the host into a worker's production targets (M2).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use htui_agent::ssh::host::SshHost;
use htui_agent::target_channel::TargetChannel;
use htui_core::model::{RepoId, RunId, TargetBinding};

use super::ops::{ChannelTargets, OpsFuture, RunHost};
use crate::isolate::git::Cli;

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
}

/// [`ChannelTargets`] over `host`: each target's channel is [`SshHost::channel_for`], the run
/// root is the target's login directory ([`SshHost::home_of`]), and `host` is the [`RunHost`]
/// the lifecycle goes to. `cli`, `checkouts` and `scratch` are [`ChannelTargets::new`]'s.
///
/// A target this host has not opened has the empty path as its root, so its places answer
/// relative paths, which resolve in the login directory where every exec of the channel starts.
/// The engine reads such a root: [`TargetOps::place_held`](super::ops::TargetOps::place_held)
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
