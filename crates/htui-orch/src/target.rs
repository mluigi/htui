//! MOD-132: preparing a target and collecting its work as a git bundle.
//!
//! M1 lands [`bundle`], the header parser every bundle is read through before any of it reaches
//! a `git` on this box (plan P7). [`seed`] makes prepare's clone on a target from a bundle made
//! here (P5), and [`collect`] brings its run branch back as a bundle and moves a local branch to
//! it (P6). The verbs the seed and the collect are built from — `bundle create`, `bundle verify`,
//! `index-pack`, the connectivity and object-kind checks and the object quarantine — are
//! [`crate::isolate::git`]'s, beside the crate's other git verbs.
//!
//! M2 adds [`ops`], the seam the engine prepares and collects a driven run through:
//! [`ops::TargetOps`], with [`ops::ChannelTargets`] as its real implementation.
//!
//! MOD-44 M1 adds [`docker`]: [`ops::ChannelTargets`] over a docker host, a container per run.
//!
//! MOD-44 M2 adds the run's place on its target ([`ops::RunPlace`], plan P28): [`isolate`]'s
//! [`isolate::ChannelIsolator`] makes and reads a driven run's step trees in its clone (P26), and
//! [`verify`]'s [`verify::ChannelVerifier`] runs its verify commands there (P27).
//! [`snapshot`]'s [`snapshot::ChannelSnapshots`] copies its committed trees to this box for
//! excerpts (P29b).
//!
//! MOD-44 M3 adds [`resolve`]: the target cascade `enqueue` resolves, and the box each item's
//! work runs on, which the pre-enqueue tag filters judge (P46).
//!
//! MOD-131 M1 adds [`ssh`]: [`ops::ChannelTargets`] over an ssh host, a directory per run under
//! the remote's login directory.
//!
//! MOD-131 M2 adds [`kinds`]: [`kinds::KindTargets`], a worker's docker and ssh targets behind one
//! [`ops::TargetOps`] (P29).
//!
//! MOD-47 M3 adds [`enrolled`]: [`ops::ChannelTargets`] over an enrolled box's own disk, which
//! clones from its checkout or remote and returns its run branch as a bundle through the store.
//!
//! MOD-131 M3 adds [`ssh_docker`]: [`ops::ChannelTargets`] over an ssh_docker host, a container
//! per run on a remote machine's docker reached by ssh, the third side of [`kinds::KindTargets`]
//! (P44).

pub mod bundle;
pub mod collect;
pub mod docker;
pub mod enrolled;
pub mod enrolled_collect;
pub mod isolate;
pub mod kinds;
pub mod ops;
pub mod resolve;
pub mod seed;
pub mod snapshot;
pub mod ssh;
pub mod ssh_docker;
mod util;
pub mod verify;
