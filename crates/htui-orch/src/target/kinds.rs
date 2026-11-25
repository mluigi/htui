//! MOD-131 M2 P29: a worker's targets of every kind behind one [`TargetOps`].
//!
//! [`KindTargets`] holds the docker side ([`production_targets`](super::docker::production_targets))
//! and the ssh side ([`production_ssh_targets`](super::ssh::production_ssh_targets)). A verb with a
//! binding goes to the ssh side for a [`TargetKind::Ssh`] target and to the docker side for every
//! other kind, as before ssh targets ran; each such verb that names a run records the run's side,
//! so the verbs that take only the run (`release`, `session`) reach the side that holds it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use htui_agent::placement::TargetSession;
use htui_core::model::{RunId, TargetBinding, TargetKind};

use super::collect::{CollectOutcome, CollectRefusal};
use super::ops::{CollectRepo, OpsFuture, PlaceRepo, PrepareRepo, RunPlace, TargetOps};
use super::seed::{PrepareRefusal, Seeded};

/// The side of a [`KindTargets`] a run's target is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    /// Every kind but `ssh`: the docker side.
    Docker,
    /// `ssh` targets.
    Ssh,
}

impl Side {
    /// The side `kind`'s targets are on. Every kind is named, so a new one is placed here before
    /// it builds (review O-L3).
    fn of(kind: TargetKind) -> Self {
        match kind {
            TargetKind::Ssh => Self::Ssh,
            TargetKind::Local | TargetKind::Docker | TargetKind::Enrolled => Self::Docker,
            // Not runnable in this build: it goes where every kind but `ssh` went before ssh
            // targets ran, until MOD-131 M3 decides its side.
            TargetKind::SshDocker => Self::Docker,
        }
    }

    /// Its name in the log.
    const fn name(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Ssh => "ssh",
        }
    }
}

/// MOD-131 P29: the docker and ssh targets of one worker as one [`TargetOps`].
///
/// - A verb with a binding goes to the ssh side for an `ssh` target, else to the docker side; one
///   that names a run (`prepare`, `collect`, `open`, `place`, `place_held`) records its side.
/// - [`session`](TargetOps::session) goes to the run's recorded side; a run with none answers
///   the place's own session.
/// - [`held`](TargetOps::held) is both sides' runs, deduplicated, each recorded on its side. While
///   one side answers, the other's failure is warned about on the first of a streak and logged at
///   debug after, until it answers again (MOD-44 R1 C-M2); both failing answer the docker side's
///   error, which the sweep's own streak logs.
/// - [`release`](TargetOps::release) goes to the run's recorded side, else to both (the first
///   error is the answer), and forgets the run once released.
pub struct KindTargets {
    docker: Arc<dyn TargetOps>,
    ssh: Arc<dyn TargetOps>,
    /// Each run's side, as the last verb that named it found it.
    runs: Mutex<BTreeMap<RunId, Side>>,
    /// Whether the docker side's `held` failed last time.
    docker_failing: AtomicBool,
    /// Whether the ssh side's `held` failed last time.
    ssh_failing: AtomicBool,
}

impl fmt::Debug for KindTargets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KindTargets")
            .field("docker", &self.docker)
            .field("ssh", &self.ssh)
            .finish_non_exhaustive()
    }
}

impl KindTargets {
    /// The targets whose `ssh` targets are `ssh`'s and every other kind `docker`'s.
    #[must_use]
    pub fn new(docker: Arc<dyn TargetOps>, ssh: Arc<dyn TargetOps>) -> Self {
        Self {
            docker,
            ssh,
            runs: Mutex::default(),
            docker_failing: AtomicBool::new(false),
            ssh_failing: AtomicBool::new(false),
        }
    }

    fn side(&self, side: Side) -> &dyn TargetOps {
        match side {
            Side::Docker => self.docker.as_ref(),
            Side::Ssh => self.ssh.as_ref(),
        }
    }

    fn failing(&self, side: Side) -> &AtomicBool {
        match side {
            Side::Docker => &self.docker_failing,
            Side::Ssh => &self.ssh_failing,
        }
    }

    /// The recorded runs, poison or not: a map of copies, never half-written.
    fn runs(&self) -> std::sync::MutexGuard<'_, BTreeMap<RunId, Side>> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `binding`'s side, recording it as `run`'s.
    fn route(&self, binding: &TargetBinding, run: RunId) -> &dyn TargetOps {
        let side = Side::of(binding.target.kind);
        self.runs().insert(run, side);
        self.side(side)
    }

    /// `side`'s `held` answered: a failure is warned about on the first of a streak, logged at
    /// debug after; a success ends the streak.
    fn heard(&self, side: Side, answer: &Result<Vec<RunId>, String>) {
        match answer {
            Ok(_) => self.failing(side).store(false, Ordering::Relaxed),
            Err(error) => {
                if self.failing(side).swap(true, Ordering::Relaxed) {
                    tracing::debug!(
                        side = side.name(),
                        %error,
                        "these targets still cannot list their runs"
                    );
                } else {
                    tracing::warn!(
                        side = side.name(),
                        %error,
                        "these targets cannot list their runs; the other targets' runs are swept"
                    );
                }
            }
        }
    }

    /// Both sides' `held`, in that order.
    async fn held_both(&self) -> Result<Vec<RunId>, String> {
        let docker = self.docker.held().await;
        let ssh = self.ssh.held().await;
        if let (Err(error), Err(_)) = (&docker, &ssh) {
            return Err(error.clone());
        }
        self.heard(Side::Docker, &docker);
        self.heard(Side::Ssh, &ssh);
        let docker: BTreeSet<RunId> = docker.unwrap_or_default().into_iter().collect();
        let ssh: BTreeSet<RunId> = ssh.unwrap_or_default().into_iter().collect();
        let mut runs = self.runs();
        for run in &docker {
            if ssh.contains(run) {
                // Held on both sides: a release goes to both.
                runs.remove(run);
            } else {
                runs.insert(*run, Side::Docker);
            }
        }
        for run in ssh.difference(&docker) {
            runs.insert(*run, Side::Ssh);
        }
        Ok(docker.union(&ssh).copied().collect())
    }

    /// `run` released on its recorded side, else on both, then forgotten.
    async fn release_run(&self, run: RunId) -> Result<(), String> {
        let side = self.runs().get(&run).copied();
        let released = match side {
            Some(side) => self.side(side).release(run).await,
            None => {
                let docker = self.docker.release(run).await;
                let ssh = self.ssh.release(run).await;
                docker.and(ssh)
            }
        };
        if released.is_ok() {
            self.runs().remove(&run);
        }
        released
    }
}

impl TargetOps for KindTargets {
    fn clone_path(&self, binding: &TargetBinding, dir: &str) -> PathBuf {
        self.side(Side::of(binding.target.kind))
            .clone_path(binding, dir)
    }

    fn prepare<'a>(
        &'a self,
        binding: &'a TargetBinding,
        req: &'a PrepareRepo,
    ) -> OpsFuture<'a, Result<Seeded, PrepareRefusal>> {
        self.route(binding, req.run).prepare(binding, req)
    }

    fn collect<'a>(
        &'a self,
        binding: &'a TargetBinding,
        req: &'a CollectRepo,
    ) -> OpsFuture<'a, Result<CollectOutcome, CollectRefusal>> {
        self.route(binding, req.run).collect(binding, req)
    }

    fn open<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
    ) -> OpsFuture<'a, Result<(), String>> {
        self.route(binding, run).open(binding, run)
    }

    /// The run's recorded side, else both; the run is forgotten once released.
    fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, Result<(), String>> {
        Box::pin(self.release_run(run))
    }

    /// Both sides' runs, deduplicated and sorted; see [`KindTargets`] for a side that fails.
    fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>> {
        Box::pin(self.held_both())
    }

    fn place<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
        repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, Result<Option<RunPlace>, String>> {
        self.route(binding, run).place(binding, run, repos)
    }

    /// The side's own `place_held`, which never makes a session (MOD-44 R1 O-M1).
    fn place_held<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
        repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, Result<Option<RunPlace>, String>> {
        self.route(binding, run).place_held(binding, run, repos)
    }

    /// The recorded side's answer now; a run with no side recorded answers the place's own.
    fn session(&self, run: RunId, place: &RunPlace) -> Option<TargetSession> {
        let side = self.runs().get(&run).copied();
        match side {
            Some(side) => self.side(side).session(run, place),
            None => place.session.clone(),
        }
    }
}
