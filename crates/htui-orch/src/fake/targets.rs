//! The scripted target ops: its builders, scripts and answers.

use super::*;

impl FakeTargets {
    /// `/fake/targets/<target>/<dir>`: nothing ever creates it.
    pub(super) fn clone_path_impl(&self, binding: &TargetBinding, dir: &str) -> PathBuf {
        Path::new(FAKE_TARGET_ROOT)
            .join(binding.target.id.to_string())
            .join(dir)
    }

    /// `None`, or the [`with_place`](Self::with_place) place; a [`refuse_place`](Self::refuse_place)
    /// refusal first.
    pub(super) fn place_impl<'a>(
        &'a self,
        _binding: &'a TargetBinding,
        _run: RunId,
        _repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, std::result::Result<Option<RunPlace>, String>> {
        let refused = self
            .place_refusals
            .lock()
            .expect("no panic holds the fake targets' lock")
            .pop_front();
        Box::pin(std::future::ready(match refused {
            Some(reason) => Err(reason),
            None => Ok(self.place.clone()),
        }))
    }

    /// A fresh fake: nothing scripted, nothing called.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A fresh fake scoped to `server_id` (MOD-44 R1 C-H1: `htui.server`).
    #[must_use]
    pub fn for_server(server_id: impl Into<String>) -> Self {
        Self {
            server: Some(server_id.into()),
            ..Self::default()
        }
    }

    /// Another handle over the **same** underlying run host for a second server (`server_id`):
    /// shares `held` state tagged by server, while keeping per-server call/lifecycle logs and
    /// target scripts.
    #[must_use]
    pub fn share_host(&self, server_id: impl Into<String>) -> Self {
        Self {
            scripts: Mutex::default(),
            calls: Mutex::default(),
            host: Arc::clone(&self.host),
            server: Some(server_id.into()),
            lifecycle: Mutex::default(),
            place: self.place.clone(),
            place_refusals: Mutex::default(),
            staged: Mutex::default(),
            stage_calls: Mutex::default(),
        }
    }

    /// This fake answering `place` for every run with `place`.
    #[must_use]
    pub fn with_place(mut self, place: RunPlace) -> Self {
        self.place = Some(place);
        self
    }

    /// MOD-47 M3 T6: this fake's `stage_collect`s answer `answers` in order, then
    /// [`StagedCollect::NotNeeded`] (the fake has no kind routing: it answers every kind).
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn with_staged(
        self,
        answers: impl IntoIterator<Item = std::result::Result<StagedCollect, CollectRefusal>>,
    ) -> Self {
        self.staged
            .lock()
            .expect("no panic holds the fake targets' lock")
            .extend(answers);
        self
    }

    /// Queues the answer of the next unanswered `stage_collect`.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    pub fn script_staged(&self, answer: StagedCollect) {
        self.staged
            .lock()
            .expect("no panic holds the fake targets' lock")
            .push_back(Ok(answer));
    }

    /// Queues a refusal, with `reason` as its sentence, for the next unanswered `stage_collect`.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    pub fn refuse_staging(&self, reason: &str) {
        self.staged
            .lock()
            .expect("no panic holds the fake targets' lock")
            .push_back(Err(CollectRefusal::Channel(
                htui_agent::target_channel::ChannelError::Unreachable(reason.to_owned()),
            )));
    }

    /// MOD-47 M3 F2: queues `refusal` for the next unanswered `stage_collect`, so a case can
    /// script a permanent one ([`refuse_staging`](Self::refuse_staging)'s is transient).
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    pub fn script_staging_refusal(&self, refusal: CollectRefusal) {
        self.staged
            .lock()
            .expect("no panic holds the fake targets' lock")
            .push_back(Err(refusal));
    }

    /// Every `stage_collect` so far, in order, with the target it was asked of.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn stage_calls(&self) -> Vec<(TargetId, CollectRepo)> {
        self.stage_calls
            .lock()
            .expect("no panic holds the fake targets' lock")
            .clone()
    }

    /// The base an unscripted `prepare` of `repo` seeds at: 40 hex, fixed per repo.
    #[must_use]
    pub fn base_of(repo: RepoId) -> String {
        format!("{}ba5eba5e", repo.as_uuid().simple())
    }

    /// The tip an unscripted `collect` of `repo` creates: 40 hex, fixed per repo.
    #[must_use]
    pub fn tip_of(repo: RepoId) -> String {
        format!("{}c011ec7d", repo.as_uuid().simple())
    }

    pub(super) fn script(&self, repo: RepoId, edit: impl FnOnce(&mut TargetScript)) {
        edit(
            self.scripts
                .lock()
                .expect("no panic holds the fake targets' lock")
                .entry(repo)
                .or_default(),
        );
    }

    /// Every `prepare` of `repo` from now on answers `seeded`.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    pub fn script_prepare(&self, repo: RepoId, seeded: Seeded) {
        self.script(repo, |script| script.prepare = Some(Ok(seeded)));
    }

    /// Every `prepare` of `repo` from now on is refused with `reason` as its sentence.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    pub fn refuse_prepare(&self, repo: RepoId, reason: &str) {
        self.script(repo, |script| script.prepare = Some(Err(reason.to_owned())));
    }

    /// Queues the outcome the next unanswered `collect` of `repo` answers.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    pub fn script_collect(&self, repo: RepoId, outcome: CollectOutcome) {
        self.script(repo, |script| script.collects.push_back(Ok(outcome)));
    }

    /// Queues a refusal, with `reason` as its sentence, for the next unanswered `collect` of
    /// `repo`.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    pub fn refuse_collect(&self, repo: RepoId, reason: &str) {
        self.script(repo, |script| {
            script.collects.push_back(Err(reason.to_owned()))
        });
    }

    /// Every call so far, in order.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn calls(&self) -> Vec<TargetCall> {
        self.calls
            .lock()
            .expect("no panic holds the fake targets' lock")
            .clone()
    }

    /// Every lifecycle call so far, in order (MOD-44 P10).
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn lifecycle(&self) -> Vec<HostCall> {
        self.lifecycle
            .lock()
            .expect("no panic holds the fake targets' lock")
            .clone()
    }

    /// The runs `lifecycle` released, in order, refused or not.
    #[must_use]
    pub fn released(&self) -> Vec<RunId> {
        self.lifecycle()
            .into_iter()
            .filter_map(|call| match call {
                HostCall::Release { run } => Some(run),
                HostCall::Open { .. } => None,
            })
            .collect()
    }

    pub(super) fn host(&self) -> std::sync::MutexGuard<'_, HostScript> {
        self.host
            .lock()
            .expect("no panic holds the fake targets' lock")
    }

    /// The next `open` is refused with `reason` as its sentence; the one after answers again.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    pub fn refuse_open(&self, reason: &str) {
        self.host().open.push_back(reason.to_owned());
    }

    /// The next `release` is refused with `reason`; the run stays held.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    pub fn refuse_release(&self, reason: &str) {
        self.host().release.push_back(reason.to_owned());
    }

    /// `run` is held, as if a place were left for it: `held` answers it until it is released.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    pub fn hold(&self, run: RunId) {
        let mut host = self.host();
        if !host
            .held
            .iter()
            .any(|(held_run, server)| *held_run == run && *server == self.server)
        {
            host.held.push((run, self.server.clone()));
        }
    }

    /// The next `held` is refused with `reason`.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    pub fn refuse_held(&self, reason: &str) {
        self.host().held_refusals.push_back(reason.to_owned());
    }

    /// The next `place` is refused with `reason` as its sentence; the one after answers again
    /// (MOD-44 P28).
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    pub fn refuse_place(&self, reason: &str) {
        self.place_refusals
            .lock()
            .expect("no panic holds the fake targets' lock")
            .push_back(reason.to_owned());
    }

    pub(super) fn answer_open(
        &self,
        binding: &TargetBinding,
        run: RunId,
    ) -> std::result::Result<(), String> {
        let after_calls = self.calls().len();
        self.lifecycle
            .lock()
            .expect("no panic holds the fake targets' lock")
            .push(HostCall::Open {
                target: binding.target.id,
                run,
                after_calls,
            });
        let mut host = self.host();
        if let Some(reason) = host.open.pop_front() {
            return Err(reason);
        }
        if !host
            .held
            .iter()
            .any(|(held_run, server)| *held_run == run && *server == self.server)
        {
            host.held.push((run, self.server.clone()));
        }
        Ok(())
    }

    pub(super) fn answer_release(&self, run: RunId) -> std::result::Result<(), String> {
        self.lifecycle
            .lock()
            .expect("no panic holds the fake targets' lock")
            .push(HostCall::Release { run });
        let mut host = self.host();
        if let Some(reason) = host.release.pop_front() {
            return Err(reason);
        }
        host.held
            .retain(|(held_run, server)| !(*held_run == run && *server == self.server));
        Ok(())
    }

    pub(super) fn answer_held(&self) -> std::result::Result<Vec<RunId>, String> {
        let mut host = self.host();
        match host.held_refusals.pop_front() {
            Some(reason) => Err(reason),
            None => Ok(host
                .held
                .iter()
                .filter(|(_, server)| *server == self.server)
                .map(|(run, _)| *run)
                .collect()),
        }
    }

    pub(super) fn log(&self, call: TargetCall) {
        self.calls
            .lock()
            .expect("no panic holds the fake targets' lock")
            .push(call);
    }

    pub(super) fn answer_prepare(
        &self,
        binding: &TargetBinding,
        req: &PrepareRepo,
    ) -> std::result::Result<Seeded, PrepareRefusal> {
        self.log(TargetCall::Prepare {
            target: binding.target.id,
            req: req.clone(),
        });
        let scripted = self
            .scripts
            .lock()
            .expect("no panic holds the fake targets' lock")
            .get(&req.repo)
            .and_then(|script| script.prepare.clone());
        match scripted {
            Some(Ok(seeded)) => Ok(seeded),
            Some(Err(reason)) => Err(PrepareRefusal::Channel(
                htui_agent::target_channel::ChannelError::Unreachable(reason),
            )),
            None => Ok(Seeded {
                base: Self::base_of(req.repo),
                reused: false,
            }),
        }
    }

    pub(super) fn answer_stage(
        &self,
        binding: &TargetBinding,
        req: &CollectRepo,
    ) -> std::result::Result<StagedCollect, CollectRefusal> {
        self.stage_calls
            .lock()
            .expect("no panic holds the fake targets' lock")
            .push((binding.target.id, req.clone()));
        self.staged
            .lock()
            .expect("no panic holds the fake targets' lock")
            .pop_front()
            .unwrap_or(Ok(StagedCollect::NotNeeded))
    }

    pub(super) fn answer_collect(
        &self,
        binding: &TargetBinding,
        req: &CollectRepo,
    ) -> std::result::Result<CollectOutcome, CollectRefusal> {
        self.log(TargetCall::Collect {
            target: binding.target.id,
            req: req.clone(),
        });
        let scripted = self
            .scripts
            .lock()
            .expect("no panic holds the fake targets' lock")
            .get_mut(&req.repo)
            .and_then(|script| script.collects.pop_front());
        match scripted {
            Some(Ok(outcome)) => Ok(outcome),
            Some(Err(reason)) => Err(CollectRefusal::Channel(
                htui_agent::target_channel::ChannelError::Unreachable(reason),
            )),
            None => Ok(CollectOutcome::Created {
                tip: Self::tip_of(req.repo),
            }),
        }
    }
}
