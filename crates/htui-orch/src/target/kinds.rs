//! MOD-131 M2 P29: a worker's targets of every kind behind one [`TargetOps`].
//!
//! [`KindTargets`] holds the docker side ([`production_targets`](super::docker::production_targets)),
//! the ssh side ([`production_ssh_targets`](super::ssh::production_ssh_targets)) and, from
//! MOD-131 M3 (plan P44), the ssh_docker side
//! ([`SshProductionHost::docker_targets`](super::ssh::SshProductionHost::docker_targets)). A verb
//! with a binding goes to the ssh side for a [`TargetKind::Ssh`] target, to the ssh_docker side
//! for a [`TargetKind::SshDocker`] one once [`KindTargets::with_ssh_docker`] set it, and to the
//! docker side for every other kind; each such verb that names a run records the run's side, so
//! the verbs that take only the run (`release`, `session`) reach the side that holds it.
//! [`held`](TargetOps::held) records each run on the sides that hold it apart from that side:
//! `release` reaches both, `session` keeps the routed side (MOD-131 M3 review B-M1).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use htui_agent::placement::TargetSession;
use htui_core::model::{RunId, TargetBinding, TargetKind};

use super::collect::{CollectOutcome, CollectRefusal};
use super::ops::{
    CollectRepo, OpsFuture, PlaceRepo, PrepareRepo, RunPlace, StagedCollect, TargetOps,
};
use super::seed::{PrepareRefusal, Seeded};

/// The side of a [`KindTargets`] a run's target is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Side {
    /// Every kind but `ssh`, `ssh_docker` and `enrolled`, and those with no side of their own:
    /// the docker side.
    Docker,
    /// `ssh` targets.
    Ssh,
    /// `ssh_docker` targets (MOD-131 M3).
    SshDocker,
    /// `enrolled` targets (MOD-47 M3): a worker on the person's own box.
    Enrolled,
}

impl Side {
    /// Every side, in the order `held` asks them and a release reaches them.
    const ALL: [Self; 4] = [Self::Docker, Self::Ssh, Self::SshDocker, Self::Enrolled];

    /// The side `kind`'s targets are on. Every kind is named, so a new one is placed here before
    /// it builds (review O-L3).
    fn of(kind: TargetKind) -> Self {
        match kind {
            TargetKind::Ssh => Self::Ssh,
            TargetKind::SshDocker => Self::SshDocker,
            TargetKind::Enrolled => Self::Enrolled,
            TargetKind::Local | TargetKind::Docker => Self::Docker,
        }
    }

    /// Its index in [`ALL`](Self::ALL).
    const fn index(self) -> usize {
        match self {
            Self::Docker => 0,
            Self::Ssh => 1,
            Self::SshDocker => 2,
            Self::Enrolled => 3,
        }
    }

    /// Its name in the log.
    const fn name(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Ssh => "ssh",
            Self::SshDocker => "ssh_docker",
            Self::Enrolled => "enrolled",
        }
    }
}

/// The sides a [`KindTargets`] knows a run on (MOD-131 M3 review B-M1).
#[derive(Debug, Clone, Default)]
struct Record {
    /// The side the last verb with a binding sent the run to: its `session` is this side's.
    routed: Option<Side>,
    /// The sides the last `held` found holding the run; a release reaches them too.
    holders: BTreeSet<Side>,
}

impl Record {
    /// Every side the run is known on: the routed one and the holders.
    fn sides(&self) -> BTreeSet<Side> {
        let mut sides = self.holders.clone();
        sides.extend(self.routed);
        sides
    }
}

/// MOD-131 P29, P44: the docker, ssh and ssh_docker targets of one worker as one [`TargetOps`],
/// and from MOD-47 M3 its enrolled target.
///
/// - A verb with a binding goes to the ssh side for an `ssh` target, to the ssh_docker side for
///   an `ssh_docker` one when there is one ([`with_ssh_docker`](Self::with_ssh_docker)), to the
///   enrolled side for an `enrolled` one when there is one
///   ([`with_enrolled`](Self::with_enrolled)), else to the docker side; one that names a run
///   (`prepare`, `collect`, `stage_collect`, `open`, `place`, `place_held`) records its side as
///   the run's routed side.
/// - [`held`](TargetOps::held) is every side's runs, deduplicated, each recorded on the sides
///   that hold it, apart from its routed side: run markers carry no kind, so a run on a remote
///   login shared by an ssh and an ssh_docker target is held on both (MOD-131 M3 review B-M1).
///   While one side answers, each other side's failure is warned about on the first of its own
///   streak and logged at debug after, until it answers again (MOD-44 R1 C-M2); every side
///   failing answers the docker side's error, which the sweep's own streak logs.
/// - [`session`](TargetOps::session) goes to the run's routed side; a run with none (resumed
///   after a restart) answers the first side holding it that has a session for it, and a run
///   with no side recorded the place's own session.
/// - [`release`](TargetOps::release) goes to the run's routed side and the sides holding it,
///   else to every side (the first error is the answer), and forgets the run once released.
pub struct KindTargets {
    docker: Arc<dyn TargetOps>,
    ssh: Arc<dyn TargetOps>,
    /// The ssh_docker side; `None` sends `ssh_docker` targets to the docker side.
    ssh_docker: Option<Arc<dyn TargetOps>>,
    /// The enrolled side; `None` sends `enrolled` targets to the docker side.
    enrolled: Option<Arc<dyn TargetOps>>,
    /// Each run's sides: the one the last verb with a binding routed it to, and those the last
    /// `held` found holding it.
    runs: Mutex<BTreeMap<RunId, Record>>,
    /// Whether each side's `held` failed last time, by [`Side::index`].
    failing: [AtomicBool; 4],
}

impl fmt::Debug for KindTargets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KindTargets")
            .field("docker", &self.docker)
            .field("ssh", &self.ssh)
            .field("ssh_docker", &self.ssh_docker)
            .field("enrolled", &self.enrolled)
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
            ssh_docker: None,
            enrolled: None,
            runs: Mutex::default(),
            failing: [const { AtomicBool::new(false) }; 4],
        }
    }

    /// These targets with `ssh_docker` as the side of every `ssh_docker` target (MOD-131 M3
    /// P44); without it they go to the docker side.
    #[must_use]
    pub fn with_ssh_docker(mut self, ssh_docker: Arc<dyn TargetOps>) -> Self {
        self.ssh_docker = Some(ssh_docker);
        self
    }

    /// These targets with `enrolled` as the side of every `enrolled` target (MOD-47 M3); without
    /// it they go to the docker side.
    #[must_use]
    pub fn with_enrolled(mut self, enrolled: Arc<dyn TargetOps>) -> Self {
        self.enrolled = Some(enrolled);
        self
    }

    /// `side`'s targets, when this has the side.
    fn ops(&self, side: Side) -> Option<&dyn TargetOps> {
        match side {
            Side::Docker => Some(self.docker.as_ref()),
            Side::Ssh => Some(self.ssh.as_ref()),
            Side::SshDocker => self.ssh_docker.as_deref(),
            Side::Enrolled => self.enrolled.as_deref(),
        }
    }

    /// Every side this has, in [`Side::ALL`]'s order.
    fn sides(&self) -> impl Iterator<Item = (Side, &dyn TargetOps)> {
        Side::ALL
            .into_iter()
            .filter_map(|side| self.ops(side).map(|ops| (side, ops)))
    }

    /// The side `kind`'s targets go to here: [`Side::of`], the docker side for a side this does
    /// not have.
    fn side_of(&self, kind: TargetKind) -> Side {
        let side = Side::of(kind);
        if self.ops(side).is_some() {
            side
        } else {
            Side::Docker
        }
    }

    /// `side`'s targets: the docker side for a side this does not have.
    fn side(&self, side: Side) -> &dyn TargetOps {
        self.ops(side).unwrap_or_else(|| self.docker.as_ref())
    }

    fn failing(&self, side: Side) -> &AtomicBool {
        &self.failing[side.index()]
    }

    /// The recorded runs, poison or not: a map of copies, never half-written.
    fn runs(&self) -> std::sync::MutexGuard<'_, BTreeMap<RunId, Record>> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `binding`'s side, recording it as `run`'s routed side.
    fn route(&self, binding: &TargetBinding, run: RunId) -> &dyn TargetOps {
        let side = self.side_of(binding.target.kind);
        self.runs().entry(run).or_default().routed = Some(side);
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

    /// Every side's `held`, in [`Side::ALL`]'s order.
    async fn held_all(&self) -> Result<Vec<RunId>, String> {
        let mut answers = Vec::new();
        for (side, ops) in self.sides() {
            answers.push((side, ops.held().await));
        }
        if answers.iter().all(|(_, answer)| answer.is_err()) {
            let first = answers.into_iter().find_map(|(_, answer)| answer.err());
            return Err(first.unwrap_or_default());
        }
        let mut holders: BTreeMap<RunId, BTreeSet<Side>> = BTreeMap::new();
        for (side, answer) in answers {
            self.heard(side, &answer);
            for run in answer.unwrap_or_default() {
                holders.entry(run).or_default().insert(side);
            }
        }
        let held = holders.keys().copied().collect();
        // Each run recorded on the sides that hold it, so a release reaches them all; its routed
        // side stays, so its session does not move (review B-M1).
        let mut runs = self.runs();
        for (run, sides) in holders {
            runs.entry(run).or_default().holders = sides;
        }
        Ok(held)
    }

    /// `run` released on its recorded sides, else on every side, then forgotten.
    async fn release_run(&self, run: RunId) -> Result<(), String> {
        let recorded = self
            .runs()
            .get(&run)
            .map(Record::sides)
            .filter(|sides| !sides.is_empty());
        let sides: Vec<Side> = match recorded {
            Some(sides) => sides.into_iter().collect(),
            None => self.sides().map(|(side, _)| side).collect(),
        };
        let mut released = Ok(());
        for side in sides {
            let answer = self.side(side).release(run).await;
            released = released.and(answer);
        }
        if released.is_ok() {
            self.runs().remove(&run);
        }
        released
    }
}

impl TargetOps for KindTargets {
    fn clone_path(&self, binding: &TargetBinding, dir: &str) -> PathBuf {
        self.side(self.side_of(binding.target.kind))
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

    fn stage_collect<'a>(
        &'a self,
        binding: &'a TargetBinding,
        req: &'a CollectRepo,
    ) -> OpsFuture<'a, Result<StagedCollect, CollectRefusal>> {
        self.route(binding, req.run).stage_collect(binding, req)
    }

    fn open<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
    ) -> OpsFuture<'a, Result<(), String>> {
        self.route(binding, run).open(binding, run)
    }

    /// The run's recorded sides, else every side; the run is forgotten once released.
    fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, Result<(), String>> {
        Box::pin(self.release_run(run))
    }

    /// Every side's runs, deduplicated and sorted; see [`KindTargets`] for a side that fails.
    fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>> {
        Box::pin(self.held_all())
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

    /// The routed side's answer now; a run with none, the first side holding it that answers
    /// one; a run with no side recorded, the place's own (review B-M1).
    fn session(&self, run: RunId, place: &RunPlace) -> Option<TargetSession> {
        let Some(record) = self.runs().get(&run).cloned() else {
            return place.session.clone();
        };
        match record.routed {
            Some(side) => self.side(side).session(run, place),
            None if record.holders.is_empty() => place.session.clone(),
            None => record
                .holders
                .into_iter()
                .find_map(|side| self.side(side).session(run, place)),
        }
    }
}
