//! MOD-44 M1: a docker target's [`TargetOps`](super::ops::TargetOps): [`ChannelTargets`] over
//! one [`DockerHost`] (plan P2, P10).
//!
//! Every run gets a container of its own, `htui-run-<run>`, whose run volume holds the clone at
//! [`RUN_ROOT`]. The channel factory answers the run's container, so MOD-132's relative
//! `htui-runs/<run>/<repo>` resolves under [`RUN_ROOT`] (every exec carries `-w`), and
//! [`TargetOps::clone_path`](super::ops::TargetOps::clone_path) answers the absolute path inside
//! the container the child box records. The host is the [`RunHost`]: `open` makes the container
//! exist and run, `release` removes it and its volume, `held` lists the runs this box still has
//! containers or volumes for.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use htui_agent::docker::RUN_ROOT;
use htui_agent::docker::container::DockerHost;
use htui_agent::target_channel::TargetChannel;
use htui_core::model::{RepoId, RunId, TargetBinding};

use super::ops::{ChannelTargets, OpsFuture, RunHost};
use crate::isolate::git::Cli;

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
