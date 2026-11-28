//! The scripted isolator: its builders, recorders and read-backs.

use super::*;

impl FakeIsolator {
    /// A fresh isolator: nothing scripted, counter at zero.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue the `after_hash` the next [`capture`](Isolator::capture) reports for every repo.
    ///
    /// `Some(hash)` pins the value — criterion 7 queues two *identical* ones, which is the whole
    /// content of "two consecutive implement attempts producing an identical `after_hash`"
    /// (`docs/ANA-2.md:2103`). `None` is "the step committed nothing", the shape the recovery sweep
    /// of milestone 5 reads as an unfinished step.
    pub fn script_after(&self, hash: Option<&str>) {
        self.after
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(hash.map(str::to_owned));
    }

    /// Make the next [`prepare`](Isolator::prepare) refuse with `reason` instead of inventing
    /// trees.
    ///
    /// Stage 2 is the first thing the walk does after it moves a step `pending -> running`
    /// (`docs/ANA-2.md:633`), so this is the shortest way to put an error in the region where a
    /// step is live and no settle has happened yet — the region ANA-2 `:639` gives an
    /// unconditioned `running -> failed`.
    pub fn refuse_prepare(&self, reason: &str) {
        self.refusals
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(reason.to_owned());
    }

    /// Make the next [`reconcile`](Isolator::reconcile) refuse with `reason`.
    ///
    /// `reconcile` lands on a step that is already `done`, which is the one place in the walk
    /// where `fail_hard` cannot move the row (blueprint H-2) — so what a refusal here does is a
    /// park, and a test needs to be able to cause one.
    pub fn refuse_reconcile(&self, reason: &str) {
        self.push_reconcile_failure(IsolateError::Refused(reason.to_owned()));
    }

    /// Make the next [`reconcile`](Isolator::reconcile) fail with a `git` error rather than a
    /// refusal — an `index.lock` that outlived its three retries, say.
    ///
    /// The distinction is the one blueprint H-2 had to decide: a refusal is a sentence about the
    /// tree, a `Git` error is a sentence about the verb, and **both** park, because the step is
    /// `done` either way and there is no status a failure could be written to.
    pub fn fail_reconcile(&self, reason: &str) {
        self.push_reconcile_failure(IsolateError::Git(reason.to_owned()));
    }

    /// The queue both of the two above push to.
    pub(super) fn push_reconcile_failure(&self, err: IsolateError) {
        self.reconcile_failures
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(err);
    }

    /// Root every tree [`prepare`](Isolator::prepare) reports at `dir`: `cwd` becomes `dir` and
    /// each repo's tree `dir/<repo id>`, for every step (MOD-7 milestone 4). The fake still creates
    /// nothing; a case that wants files under a tree writes them there itself, which is how the
    /// excerpt pass gets a readable root without a real isolator.
    pub fn root_trees_at(&self, dir: impl Into<PathBuf>) {
        *self
            .tree_root
            .lock()
            .expect("no panic holds the fake isolator's lock") = Some(dir.into());
    }

    /// Make every [`prepare`](Isolator::prepare) report `dirs` as its `extra_dirs`.
    ///
    /// The fake puts all of its trees under one `cwd`, which is the `worktree`/`copy` shape and
    /// leaves the list empty; plan D28's `local`/`shared_serialized` shape is the one that fills
    /// it, and this is how a case reaches it without a filesystem.
    pub fn script_extra_dirs(&self, dirs: Vec<PathBuf>) {
        *self
            .extra_dirs
            .lock()
            .expect("no panic holds the fake isolator's lock") = dirs;
    }

    /// Queue the answer of the next [`diff`](Isolator::diff): a block, or `None` for "nothing to
    /// show". An unscripted call answers `None`, so a case that never scripts one sees the shape
    /// of a box with no `git`.
    pub fn script_diff(&self, block: Option<DiffBlock>) {
        self.diffs
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(Ok(block));
    }

    /// Make the next [`diff`](Isolator::diff) fail with a `git` error, the shape plan D67 degrades
    /// to a prompt note rather than a failed step (the diff is advisory, D55).
    pub fn fail_diff(&self, reason: &str) {
        self.diffs
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(Err(IsolateError::Git(reason.to_owned())));
    }

    /// Every [`diff`](Isolator::diff) call so far, as the rows it was handed.
    #[must_use]
    pub fn diff_requests(&self) -> Vec<DiffRequest> {
        self.diff_requests
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .clone()
    }

    /// MOD-9 D119: queue the answer of the next [`changed_paths`](Isolator::changed_paths). An
    /// unscripted call answers `ChangedPaths::default()`, the shape of a box with no `git`.
    pub fn script_changed_paths(&self, paths: ChangedPaths) {
        self.changed
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(Ok(paths));
    }

    /// MOD-9 D119: make the next [`changed_paths`](Isolator::changed_paths) fail with a `git`
    /// error, which the engine degrades to a prompt note (MOD-9 D122).
    pub fn fail_changed_paths(&self, reason: &str) {
        self.changed
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(Err(IsolateError::Git(reason.to_owned())));
    }

    /// MOD-9 D135: every [`changed_paths`](Isolator::changed_paths) call so far, as the rows it
    /// was handed.
    #[must_use]
    pub fn changed_path_requests(&self) -> Vec<DiffRequest> {
        self.changed_path_requests
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .clone()
    }

    /// MOD-89 D2: queue the answer of the next [`env_files`](Isolator::env_files). An unscripted
    /// call answers `EnvFiles::default()`: trees that hold no env file.
    pub fn script_env_files(&self, files: EnvFiles) {
        self.env_file_answers
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(Ok(files));
    }

    /// MOD-89 D2: make the next [`env_files`](Isolator::env_files) fail with a `git` error, which
    /// the engine reads as "nothing found" plus a `warn`.
    pub fn fail_env_files(&self, reason: &str) {
        self.env_file_answers
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(Err(IsolateError::Git(reason.to_owned())));
    }

    /// MOD-89 review L5: the next [`env_files`](Isolator::env_files) call sends
    /// `Cancel { grace }` on `signal` before it answers, as a cancel landing mid-scan would.
    pub(super) fn cancel_at_env_files(
        &self,
        signal: watch::Sender<Signal>,
        grace: std::time::Duration,
    ) {
        *self
            .cancel_at_env_files
            .lock()
            .expect("no panic holds the fake isolator's lock") = Some((signal, grace));
    }

    /// MOD-89: every [`env_files`](Isolator::env_files) call so far, as `(cwd, extra_dirs)`,
    /// failed ones included.
    #[must_use]
    pub fn env_file_requests(&self) -> Vec<(PathBuf, Vec<PathBuf>)> {
        self.env_file_requests
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .clone()
    }

    /// Every [`reconcile`](Isolator::reconcile) call so far, as `(winner, siblings)`, refusals
    /// included.
    #[must_use]
    pub fn reconciles(&self) -> Vec<(StepId, Vec<StepId>)> {
        self.reconciles
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .clone()
    }

    /// How many times [`prepare`](Isolator::prepare) has been called on this isolator.
    ///
    /// The trait promises no idempotence (`crate::isolate::Isolator::prepare`) and this fake mints
    /// a fresh `before_hash` per call, so "once per step" is a property a case has to be able to
    /// assert rather than assume.
    #[must_use]
    pub fn prepares(&self) -> u32 {
        *self
            .prepares
            .lock()
            .expect("no panic holds the fake isolator's lock")
    }

    /// How many times [`cleanup`](Isolator::cleanup) has been called.
    ///
    /// Plan D36 makes this exactly one per run, after the terminal `finish_run`, and ANA-2
    /// invariant 6 makes "not once per step" the whole point — so it is a count and not a flag.
    #[must_use]
    pub fn cleanups(&self) -> u32 {
        *self
            .cleanups
            .lock()
            .expect("no panic holds the fake isolator's lock")
    }

    /// Make the next [`reset`](Isolator::reset) refuse with `reason`, reported against the first
    /// row's repository — the shape D93's park reads from a real isolator's `dirty_tree_not_reset`.
    pub fn script_reset_refusal(&self, reason: &str) {
        self.reset_refusals
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(reason.to_owned());
    }

    /// How many times [`reset`](Isolator::reset) has been called, refusals included.
    #[must_use]
    pub fn resets(&self) -> u32 {
        *self
            .resets
            .lock()
            .expect("no panic holds the fake isolator's lock")
    }

    /// How many times [`release`](Isolator::release) has been called.
    #[must_use]
    pub fn releases(&self) -> u32 {
        *self
            .releases
            .lock()
            .expect("no panic holds the fake isolator's lock")
    }

    /// MOD-125 M3 D5a: how many times [`reacquire`](Isolator::reacquire) has been called,
    /// refusals included.
    #[must_use]
    pub fn reacquires(&self) -> u32 {
        *self
            .reacquires
            .lock()
            .expect("no panic holds the fake isolator's lock")
    }

    /// MOD-125 M3 D5a: make the next [`reacquire`](Isolator::reacquire) refuse with `reason` —
    /// the real isolator's `moved_while_stopped` — holding no guard afterwards.
    pub fn refuse_reacquire(&self, reason: &str) {
        self.reacquire_refusals
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(reason.to_owned());
    }

    /// Make the `n`-th [`reconcile`](Isolator::reconcile) call (1-based, counting every call this
    /// isolator has seen) record itself, signal the returned [`Notify`] and then **never return**
    /// (blueprint F-A, A-2).
    ///
    /// This is the crash between stage 6's `done` and the merge (plan D97): a *failed* reconcile
    /// parks the run, which no sweep adopts, so only a reconcile that never answers leaves the run
    /// `running` with an unmerged winner. The case drops the walk once the signal fires
    /// (`conformance::until_stalled`).
    ///
    /// MOD-138 M3 T4: stalls add up, so a concurrent walk can leave two winners unmerged.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn stall_nth_reconcile(&self, n: u32) -> Arc<Notify> {
        let notify = Arc::new(Notify::new());
        self.reconcile_stall
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push((n, Arc::clone(&notify), None));
        notify
    }

    /// Make the `n`-th [`reconcile`](Isolator::reconcile) call (1-based, as
    /// [`stall_nth_reconcile`](Self::stall_nth_reconcile)) record itself, signal the first
    /// returned [`Notify`], and wait for the second before it answers as it otherwise would.
    ///
    /// Plan D145's seam: another writer moves a row while a sweep's recovery is inside the
    /// reconcile, so the write after it finds the row moved.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn pause_nth_reconcile(&self, n: u32) -> (Arc<Notify>, Arc<Notify>) {
        let (reached, resume) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        self.reconcile_stall
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push((n, Arc::clone(&reached), Some(Arc::clone(&resume))));
        (reached, resume)
    }

    /// MOD-139 M3 T1: the next [`premerge`](Isolator::premerge) answers the default report, but
    /// the part keyed `key` is `Conflicted { paths }` in every repo it committed in and every
    /// later part that committed there `NotAttempted`; a part with no commits in a repo reads
    /// `NoCommits` there, as GixIsolator answers (scripted by key, blueprint P-15). FIFO with
    /// [`refuse_premerge`](Self::refuse_premerge).
    pub fn conflict_premerge(&self, key: &str, paths: &[&str]) {
        self.premerge_answers
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(PremergeScript::Conflict {
                key: key.to_owned(),
                paths: paths.iter().map(|path| (*path).to_owned()).collect(),
            });
    }

    /// MOD-139 M3 T1: the next [`premerge`](Isolator::premerge) fails with
    /// `IsolateError::Refused(reason)`, which fails the step (plan D3).
    pub fn refuse_premerge(&self, reason: &str) {
        self.premerge_answers
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(PremergeScript::Refuse(reason.to_owned()));
    }

    /// MOD-139 M3 T1: the `n`-th [`premerge`](Isolator::premerge) call (1-based) logs itself,
    /// signals the returned [`Notify`] and then **never returns**: a crash mid-pre-merge.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn stall_nth_premerge(&self, n: u32) -> Arc<Notify> {
        let notify = Arc::new(Notify::new());
        self.premerge_stall
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push((n, Arc::clone(&notify)));
        notify
    }

    /// MOD-139 M3 T1: the `n`-th [`reset`](Isolator::reset) call (1-based, as
    /// [`resets`](Self::resets) counts) logs itself, is counted, signals the returned [`Notify`]
    /// and then **never returns**: a crash before a round's end reset.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn stall_nth_reset(&self, n: u32) -> Arc<Notify> {
        let notify = Arc::new(Notify::new());
        self.reset_stall
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push((n, Arc::clone(&notify)));
        notify
    }

    /// MOD-125 M3 D4: the `n`-th [`prepare`](Isolator::prepare) call (1-based, as
    /// [`prepares`](Self::prepares) counts) logs itself, is counted, signals the returned
    /// [`Notify`] and then **never returns**: a stop before the step's session opened, so its log
    /// holds no row.
    ///
    /// # Panics
    /// When the lock is poisoned, which no case does.
    pub fn stall_nth_prepare(&self, n: u32) -> Arc<Notify> {
        let notify = Arc::new(Notify::new());
        self.prepare_stall
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push((n, Arc::clone(&notify)));
        notify
    }

    /// MOD-139 M3 T1: the next [`unmerged`](Isolator::unmerged) answers the steps of the parts
    /// keyed `keys`, in the order the parts were handed (an unknown key is ignored). Unscripted,
    /// it answers nothing. FIFO with [`fail_unmerged`](Self::fail_unmerged).
    pub fn script_unmerged(&self, keys: &[&str]) {
        self.unmerged_answers
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(Ok(keys.iter().map(|key| (*key).to_owned()).collect()));
    }

    /// MOD-139 M3 R1 (ruling R-6): the next [`unmerged`](Isolator::unmerged) fails with
    /// `IsolateError::Git(reason)`, a post-check that could not read the trees. The call is still
    /// logged and recorded. FIFO with [`script_unmerged`](Self::script_unmerged).
    pub fn fail_unmerged(&self, reason: &str) {
        self.unmerged_answers
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(Err(IsolateError::Git(reason.to_owned())));
    }

    /// MOD-139 M3 T1: every [`premerge`](Isolator::premerge) call so far, as `(integrate step,
    /// part steps in the order handed)`, refused and stalled ones included.
    #[must_use]
    pub fn premerge_requests(&self) -> Vec<(StepId, Vec<StepId>)> {
        self.premerge_requests
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .clone()
    }

    /// MOD-139 M3 T1: every [`unmerged`](Isolator::unmerged) call so far, as `(integrate step,
    /// part steps in the order handed)`.
    #[must_use]
    pub fn unmerged_requests(&self) -> Vec<(StepId, Vec<StepId>)> {
        self.unmerged_requests
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .clone()
    }

    /// The default pre-merge report, with `conflict` (a part key and its paths) stopping every
    /// repo at that part. Merge commits are `fake:merge:<part>:<n>`, `n` the hash counter's.
    pub(super) fn premerge_report(
        &self,
        trees: &[RunStepTree],
        parts: &[PartTip],
        conflict: Option<&(String, Vec<String>)>,
    ) -> PremergeReport {
        let repos = trees
            .iter()
            .map(|tree| {
                let mut head = tree.base_ref.clone();
                let mut stopped = false;
                let parts = parts
                    .iter()
                    .map(|part| {
                        // GixIsolator's `committed_tip`: an `after_hash` equal to its
                        // `before_hash` committed nothing.
                        let tip = part
                            .commits
                            .iter()
                            .find(|commit| commit.repo_id == tree.repo_id)
                            .and_then(|commit| {
                                commit
                                    .after_hash
                                    .clone()
                                    .filter(|after| *after != commit.before_hash)
                            });
                        // `premerge_repo`'s order: no commits before a stopped repo.
                        let merge = if tip.is_none() {
                            PartMerge::NoCommits
                        } else if stopped {
                            PartMerge::NotAttempted
                        } else if let Some((_, paths)) =
                            conflict.filter(|(key, _)| *key == part.key)
                        {
                            stopped = true;
                            PartMerge::Conflicted {
                                paths: paths.clone(),
                            }
                        } else {
                            let commit = format!("fake:merge:{}:{}", part.step, self.tick());
                            head.clone_from(&commit);
                            PartMerge::Merged { commit }
                        };
                        PartPremerge {
                            step: part.step,
                            key: part.key.clone(),
                            tip,
                            merge,
                        }
                    })
                    .collect();
                RepoPremerge {
                    repo_id: tree.repo_id,
                    name: tree.repo_id.to_string(),
                    head,
                    parts,
                }
            })
            .collect();
        PremergeReport { repos }
    }

    /// The stall's signal and, for a pause, its resume, when `call` is the stalled one, taking
    /// them (one-shot).
    pub(super) fn reconcile_stall_at(
        &self,
        call: usize,
    ) -> Option<(Arc<Notify>, Option<Arc<Notify>>)> {
        let mut stalls = self
            .reconcile_stall
            .lock()
            .expect("no panic holds the fake isolator's lock");
        let at = stalls
            .iter()
            .position(|(n, _, _)| usize::try_from(*n).is_ok_and(|n| n == call))?;
        let (_, notify, resume) = stalls.remove(at);
        Some((notify, resume))
    }

    /// Take `step`'s `shared_serialized` guard, if it holds one; dropping it frees the lock.
    ///
    /// Keyed by the step half alone (blueprint F-I): a step id names one run's step.
    pub(super) fn release_step(&self, step: StepId) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let mut held = self
            .held
            .lock()
            .expect("no panic holds the fake isolator's lock");
        let key = held
            .keys()
            .find(|(_, held_step)| *held_step == step)
            .copied();
        key.and_then(|key| held.remove(&key))
    }

    /// MOD-133 D8: the next [`land`](Isolator::land) answers `outcome`.
    pub fn script_land(&self, outcome: LandOutcome) {
        self.land_answers
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(Ok(outcome));
    }

    /// MOD-133 D8: the next [`land`](Isolator::land) fails with `err`, which leaves the record
    /// `pending`.
    pub fn fail_land(&self, err: IsolateError) {
        self.land_answers
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(Err(err));
    }

    /// MOD-133 M3 D3: every [`reconcile_onto`](Isolator::reconcile_onto) call so far, plain
    /// `reconcile`s included (with `onto: None`), in call order.
    #[must_use]
    pub fn reconcile_onto_log(&self) -> Vec<ReconcileOnto> {
        self.reconcile_onto_log
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .clone()
    }

    /// MOD-133 D8: every [`land`](Isolator::land) request so far, in call order.
    #[must_use]
    pub fn land_requests(&self) -> Vec<LandRequest> {
        self.land_requests
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .clone()
    }

    /// MOD-166 D7: from now on [`paths_at`](Isolator::paths_at) answers each of `paths` missing,
    /// at every commit of every repo.
    pub fn missing_paths<P: Into<String>>(&self, paths: impl IntoIterator<Item = P>) {
        self.missing_paths
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .extend(paths.into_iter().map(Into::into));
    }

    /// MOD-166 M1 F2: from now on [`paths_at`](Isolator::paths_at) answers each of `paths`
    /// missing in `repo`, at every commit of it; other repos still hold them.
    pub fn missing_paths_in<P: Into<String>>(
        &self,
        repo: RepoId,
        paths: impl IntoIterator<Item = P>,
    ) {
        self.missing_paths_in
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .entry(repo)
            .or_default()
            .extend(paths.into_iter().map(Into::into));
    }

    /// MOD-166 M1 F2: from now on every [`paths_at`](Isolator::paths_at) call fails with
    /// `IsolateError::Git(reason)`.
    pub fn paths_at_error(&self, reason: &str) {
        *self
            .paths_at_error
            .lock()
            .expect("no panic holds the fake isolator's lock") = Some(reason.to_owned());
    }

    /// MOD-166 M1 F2: from now on every [`paths_at`](Isolator::paths_at) call answers `paths`,
    /// whatever it was asked.
    pub fn script_paths_at<P: Into<String>>(&self, paths: impl IntoIterator<Item = P>) {
        *self
            .paths_at_answer
            .lock()
            .expect("no panic holds the fake isolator's lock") =
            Some(paths.into_iter().map(Into::into).collect());
    }

    /// MOD-166 D7: every [`paths_at`](Isolator::paths_at) call so far, as `(repo, commit,
    /// paths)`, in call order.
    #[must_use]
    pub fn paths_at_requests(&self) -> Vec<(RepoId, String, Vec<String>)> {
        self.paths_at_requests
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .clone()
    }

    /// MOD-166 D8: from now on every [`pin_view`](Isolator::pin_view) call answers `view`
    /// (`None`: no checkout, or a commit it lacks), whatever it was asked.
    pub fn script_pin_view(&self, view: Option<PinView>) {
        *self
            .pin_view_answer
            .lock()
            .expect("no panic holds the fake isolator's lock") = view;
    }

    /// MOD-166 D8: every [`pin_view`](Isolator::pin_view) call so far, as `(repo, default branch,
    /// pinned commit, paths)`, in call order.
    #[must_use]
    pub fn pin_view_requests(&self) -> Vec<PinViewRequest> {
        self.pin_view_requests
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .clone()
    }

    /// MOD-145 P7: `repos` are plain folders from now on: `prepare` gives each the mode
    /// [`Vcs::isolation_for`] answers (`copy` under `worktree`), at a folder base, and refuses one
    /// under `shared_serialized`; `capture` writes no commit row for it.
    pub fn script_folders(&self, repos: &[RepoId]) {
        self.folders
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .extend(repos.iter().copied());
    }

    /// MOD-145 P13: the next logged [`sync_folders`](Isolator::sync_folders) answers `synced`.
    pub fn script_folder_sync(&self, synced: Vec<FolderSync>) {
        self.folder_syncs
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(Ok(synced));
    }

    /// MOD-145 P13: the next logged [`sync_folders`](Isolator::sync_folders) refuses with
    /// `reason` (e.g. a `folder_conflict` sentence).
    pub fn refuse_folder_sync(&self, reason: &str) {
        self.folder_syncs
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push_back(Err(reason.to_owned()));
    }

    /// Whether `tree` is a folder's row: a scripted folder, or a folder base.
    pub(super) fn is_folder_row(&self, tree: &RunStepTree) -> bool {
        is_folder_base(&tree.base_ref)
            || self
                .folders
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .contains(&tree.repo_id)
    }

    /// MOD-138 M3 T3: every call this isolator has seen, in order (see [`IsolatorCall`]).
    #[must_use]
    pub fn call_log(&self) -> Vec<IsolatorCall> {
        self.call_log
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .clone()
    }

    /// MOD-138 M3 T3 (F14): from now on each `reconcile` yields once after it records itself, so
    /// two landings in flight are both inside `reconcile` at once unless the walk serialises them.
    pub fn interleave_reconciles(&self) {
        self.interleave_reconciles.store(true, Ordering::SeqCst);
    }

    /// MOD-138 M3 T3: the most `reconcile` calls that were in progress at once.
    #[must_use]
    pub fn reconcile_high_water(&self) -> u32 {
        self.reconciling
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .1
    }

    /// MOD-138 M3 T3: how many times a step's window (`prepare`..`capture`, or inside
    /// `reconcile`) opened while another step's was open and either of the two was in place
    /// (`local` or `shared_serialized`). A concurrent walk must keep this at `0` (blueprint A3).
    #[must_use]
    pub fn in_place_overlaps(&self) -> u32 {
        *self
            .in_place_overlaps
            .lock()
            .expect("no panic holds the fake isolator's lock")
    }

    pub(super) fn log(&self, call: IsolatorCall) {
        self.call_log
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .push(call);
    }

    /// Opens `step`'s `window`, counting an overlap when another step's window is open and either
    /// is in place.
    pub(super) fn open_window(&self, step: StepId, window: Window, in_place: bool) {
        let mut windows = self
            .windows
            .lock()
            .expect("no panic holds the fake isolator's lock");
        if windows
            .iter()
            .any(|(&(other, _), &other_in_place)| other != step && (in_place || other_in_place))
        {
            *self
                .in_place_overlaps
                .lock()
                .expect("no panic holds the fake isolator's lock") += 1;
        }
        windows.insert((step, window), in_place);
    }

    pub(super) fn close_window(&self, step: StepId, window: Window) {
        self.windows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&(step, window));
    }

    /// The next synthetic-hash ordinal.
    pub(super) fn tick(&self) -> u32 {
        let mut calls = self
            .calls
            .lock()
            .expect("no panic holds the fake isolator's lock");
        *calls += 1;
        *calls
    }

    /// One commit row per tree, scripted if a value is queued and synthetic otherwise.
    pub(super) fn commits(&self, step: StepId, trees: &[RunStepTree]) -> Vec<RunStepCommit> {
        let scripted = self
            .after
            .lock()
            .expect("no panic holds the fake isolator's lock")
            .pop_front();
        trees
            .iter()
            // MOD-145 P8: a folder has no commits.
            .filter(|tree| !self.is_folder_row(tree))
            .map(|tree| RunStepCommit {
                run_step_id: step,
                repo_id: tree.repo_id,
                before_hash: tree.base_ref.clone(),
                after_hash: match &scripted {
                    Some(hash) => hash.clone(),
                    None => Some(format!("fake:after:{step}:{}", self.tick())),
                },
            })
            .collect()
    }

    pub(super) fn prepare_impl<'a>(
        &'a self,
        run: RunId,
        step: StepId,
        scope: &'a [RepoId],
        isolation: Isolation,
        slot: Option<FanoutSlot<'a>>,
    ) -> IsolatorFuture<'a, Prepared> {
        Box::pin(async move {
            self.log(IsolatorCall::Prepare(step));
            let call = {
                let mut prepares = self
                    .prepares
                    .lock()
                    .expect("no panic holds the fake isolator's lock");
                *prepares += 1;
                *prepares
            };
            if let Some(stalled) = stall_at(&self.prepare_stall, call) {
                stalled.notify_one();
                std::future::pending::<()>().await;
            }
            if let Some(reason) = self
                .refusals
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .pop_front()
            {
                return Err(IsolateError::Refused(reason));
            }
            let folders = self
                .folders
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .clone();
            let vcs_of = |repo: &RepoId| {
                if folders.contains(repo) {
                    Vcs::Folder
                } else {
                    Vcs::Git
                }
            };
            if let Some(folder) = scope
                .iter()
                .find(|repo| vcs_of(repo).isolation_for(isolation).is_err())
            {
                return Err(IsolateError::Refused(folder_needs_git(
                    &folder.to_string(),
                    "this phase",
                )));
            }
            if isolation == Isolation::SharedSerialized {
                // The real `prepare` suspends before it takes the lock (its git work is
                // `spawn_blocking`), so every sibling of a `join_all` has gone `running` before the
                // first of them starts its session. Without this await the fake would run each
                // candidate to completion in turn and hide what a sibling queued behind another
                // is charged for.
                tokio::task::yield_now().await;
                // A step prepared again (a resume) must not wait on its own guard.
                drop(self.release_step(step));
                let guard = Arc::clone(&self.serial).lock_owned().await;
                self.held
                    .lock()
                    .expect("no panic holds the fake isolator's lock")
                    .insert((run, step), guard);
            }
            self.open_window(
                step,
                Window::Tree,
                matches!(isolation, Isolation::Local | Isolation::SharedSerialized),
            );
            let root = self
                .tree_root
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .clone();
            // Unset, the bytes are the ones every existing case was written against.
            let synthetic = format!("{FAKE_TREE_ROOT}/{run}/{step}");
            let tree_path = |repo: &RepoId| match &root {
                Some(dir) => dir.join(repo.to_string()).to_string_lossy().into_owned(),
                None => format!("{synthetic}/{repo}"),
            };
            let trees = scope
                .iter()
                .map(|repo| {
                    let vcs = vcs_of(repo);
                    // Refused above for a folder under `shared_serialized`.
                    let mode = vcs.isolation_for(isolation).unwrap_or(isolation);
                    // D54(a): a candidate starts from its group's base; anything else, and a repo
                    // the base does not name, gets a fresh synthetic one. A folder has no commit
                    // to start from: its base is a sentinel (MOD-145 P2).
                    let base = match (vcs, mode) {
                        (Vcs::Folder, Isolation::Local) => FOLDER_LOCAL_BASE.to_owned(),
                        (Vcs::Folder, _) => folder_copy_base(&format!("fake{}", self.tick())),
                        (Vcs::Git, _) => slot
                            .and_then(|slot| slot.base.get(repo).cloned())
                            .unwrap_or_else(|| format!("fake:base:{}", self.tick())),
                    };
                    PreparedTree {
                        tree: RunStepTree {
                            run_step_id: step,
                            repo_id: *repo,
                            mode,
                            path: tree_path(repo),
                            base_ref: base.clone(),
                            dirty: false,
                            files_changed: None,
                        },
                        before_hash: base,
                        vcs,
                    }
                })
                .collect();
            Ok(Prepared {
                trees,
                cwd: root.clone().unwrap_or_else(|| PathBuf::from(&synthetic)),
                // The fake puts every tree under one `cwd`, which is the `worktree`/`copy` shape
                // (plan D28), so this is empty unless a case scripted it with
                // [`script_extra_dirs`](FakeIsolator::script_extra_dirs).
                extra_dirs: self
                    .extra_dirs
                    .lock()
                    .expect("no panic holds the fake isolator's lock")
                    .clone(),
            })
        })
    }

    /// MOD-145 P13: logged only when `trees` hold a folder `copy` row, so no existing call log
    /// moves; then the next [`script_folder_sync`](FakeIsolator::script_folder_sync) or
    /// [`refuse_folder_sync`](FakeIsolator::refuse_folder_sync) answer, or one zero-change
    /// [`FolderSync`] per folder `copy` row unscripted.
    pub(super) fn sync_folders_impl<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, Vec<FolderSync>> {
        Box::pin(async move {
            let folders: Vec<RepoId> = trees
                .iter()
                .filter(|tree| tree.mode == Isolation::Copy && self.is_folder_row(tree))
                .map(|tree| tree.repo_id)
                .collect();
            if folders.is_empty() {
                return Ok(Vec::new());
            }
            self.log(IsolatorCall::SyncFolders(step));
            let scripted = self
                .folder_syncs
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .pop_front();
            match scripted {
                Some(Ok(synced)) => Ok(synced),
                Some(Err(reason)) => Err(IsolateError::Refused(reason)),
                None => Ok(folders
                    .into_iter()
                    .map(|repo| FolderSync {
                        repo,
                        files_changed: 0,
                    })
                    .collect()),
            }
        })
    }

    pub(super) fn capture_impl<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, Vec<RunStepCommit>> {
        Box::pin(async move {
            self.log(IsolatorCall::Capture(step));
            self.close_window(step, Window::Tree);
            drop(self.release_step(step));
            let commits = self.commits(step, trees);
            self.captured
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .insert(step, commits.clone());
            Ok(commits)
        })
    }

    /// For a fake that made no tree, a merge is the identity: this reports exactly what
    /// [`capture`](Isolator::capture) reported for the winner. `siblings` move nothing — there is
    /// no shared checkout for a sibling to have left anywhere — and are only recorded, for
    /// [`reconciles`](FakeIsolator::reconciles).
    ///
    /// **It does not consume a [`script_after`](FakeIsolator::script_after) value**, which is the
    /// one behavioural change T6 made to this double. Milestone 2 shipped `reconcile` echoing
    /// `capture`'s own body because nothing called it; now that the engine does, a `reconcile` that
    /// popped the queue would eat criterion 7's *second* scripted hash on the first step's advance
    /// and the loop would stop making sense. A step `capture` never ran for reports nothing, and
    /// `record_commits` over an empty batch writes nothing.
    ///
    /// MOD-133 M3 D3: `onto` is recorded for
    /// [`reconcile_onto_log`](FakeIsolator::reconcile_onto_log) and changes nothing else: the
    /// fake merges nothing, onto a run branch or anywhere.
    pub(super) fn reconcile_onto_impl<'a>(
        &'a self,
        winner: StepId,
        trees: &'a [RunStepTree],
        siblings: &'a [StepId],
        onto: Option<RunBranches<'a>>,
    ) -> IsolatorFuture<'a, Vec<RunStepCommit>> {
        Box::pin(async move {
            self.log(IsolatorCall::Reconcile(winner));
            self.reconcile_onto_log
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .push(ReconcileOnto {
                    winner,
                    onto: onto.map(|onto| (onto.run, onto.branches.clone())),
                });
            let call = {
                let mut reconciles = self
                    .reconciles
                    .lock()
                    .expect("no panic holds the fake isolator's lock");
                reconciles.push((winner, siblings.to_vec()));
                reconciles.len()
            };
            // MOD-138 M3 T3: the landing's window and the in-progress count, closed on every exit.
            {
                let mut reconciling = self
                    .reconciling
                    .lock()
                    .expect("no panic holds the fake isolator's lock");
                reconciling.0 += 1;
                reconciling.1 = reconciling.1.max(reconciling.0);
            }
            self.open_window(
                winner,
                Window::Landing,
                trees.iter().any(|tree| {
                    matches!(tree.mode, Isolation::Local | Isolation::SharedSerialized)
                }),
            );
            let _landing = Reconciling {
                isolator: self,
                winner,
            };
            if self.interleave_reconciles.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
            // Blueprint F-A: the crash between `done` and the merge. Recorded, signalled, and
            // then this call never answers; the case drops the walk.
            if let Some((stalled, resume)) = self.reconcile_stall_at(call) {
                stalled.notify_one();
                match resume {
                    Some(resume) => resume.notified().await,
                    None => std::future::pending::<()>().await,
                }
            }
            if let Some(err) = self
                .reconcile_failures
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .pop_front()
            {
                return Err(err);
            }
            Ok(self
                .captured
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .get(&winner)
                .cloned()
                .unwrap_or_default())
        })
    }

    /// MOD-139 M3 T1: logged first (under the integrate step), counted and recorded, then a
    /// [`stall_nth_premerge`](FakeIsolator::stall_nth_premerge) stall, then the next script;
    /// unscripted, the default report: per tree row every part with an `after_hash` there other
    /// than its `before_hash` `Merged` (`fake:merge:<part>:<n>`) and the rest `NoCommits`, `head`
    /// the last merge or the
    /// row's `base_ref`. The fake merges nothing (blueprint G-5).
    pub(super) fn premerge_impl<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
        parts: &'a [PartTip],
    ) -> IsolatorFuture<'a, PremergeReport> {
        Box::pin(async move {
            self.log(IsolatorCall::Premerge(step));
            let call = {
                let mut premerges = self
                    .premerges
                    .lock()
                    .expect("no panic holds the fake isolator's lock");
                *premerges += 1;
                *premerges
            };
            self.premerge_requests
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .push((step, parts.iter().map(|part| part.step).collect()));
            if let Some(stalled) = stall_at(&self.premerge_stall, call) {
                stalled.notify_one();
                std::future::pending::<()>().await;
            }
            let script = self
                .premerge_answers
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .pop_front();
            match script {
                Some(PremergeScript::Refuse(reason)) => Err(IsolateError::Refused(reason)),
                Some(PremergeScript::Conflict { key, paths }) => {
                    Ok(self.premerge_report(trees, parts, Some(&(key, paths))))
                }
                None => Ok(self.premerge_report(trees, parts, None)),
            }
        })
    }

    /// MOD-139 M3 T1: logged and recorded, then the next
    /// [`script_unmerged`](FakeIsolator::script_unmerged) keys as the handed parts' steps, in the
    /// order handed; unscripted, nothing.
    pub(super) fn unmerged_impl<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
        heads: &'a [RunStepCommit],
        parts: &'a [PartTip],
    ) -> IsolatorFuture<'a, Vec<StepId>> {
        Box::pin(async move {
            let _ = (trees, heads);
            self.log(IsolatorCall::Unmerged(step));
            self.unmerged_requests
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .push((step, parts.iter().map(|part| part.step).collect()));
            let keys = self
                .unmerged_answers
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .pop_front()
                .unwrap_or_else(|| Ok(Vec::new()))?;
            Ok(parts
                .iter()
                .filter(|part| keys.contains(&part.key))
                .map(|part| part.step)
                .collect())
        })
    }

    /// `fake:group-base:<repo>` per repo: stable, and **not** drawn from the hash counter, whose
    /// `fake:base:<n>` ordinals milestone 2's cases pin (blueprint H-13).
    pub(super) fn base_impl<'a>(
        &'a self,
        scope: &'a [RepoId],
    ) -> IsolatorFuture<'a, BTreeMap<RepoId, String>> {
        Box::pin(async move {
            Ok(scope
                .iter()
                .map(|repo| (*repo, format!("fake:group-base:{repo}")))
                .collect())
        })
    }

    /// MOD-133 M3 D1: logged, then `fake:run-branch:<repo>` per repo: stable, and apart from
    /// [`base`](Isolator::base)'s `fake:group-base:<repo>`, so a case can tell a step that
    /// started from the run branch (D2) from one that started from `HEAD`. Only a
    /// `pull_request` run calls it.
    pub(super) fn run_branches_impl<'a>(
        &'a self,
        branches: &'a BTreeMap<RepoId, String>,
    ) -> IsolatorFuture<'a, BTreeMap<RepoId, String>> {
        Box::pin(async move {
            self.log(IsolatorCall::RunBranches);
            Ok(branches
                .keys()
                .map(|repo| (*repo, format!("fake:run-branch:{repo}")))
                .collect())
        })
    }

    /// The next [`script_diff`](FakeIsolator::script_diff) or
    /// [`fail_diff`](FakeIsolator::fail_diff) answer, or `None` unscripted; the rows are recorded
    /// for [`diff_requests`](FakeIsolator::diff_requests) either way.
    pub(super) fn diff_impl<'a>(
        &'a self,
        trees: &'a [RunStepTree],
        commits: &'a [RunStepCommit],
    ) -> IsolatorFuture<'a, Option<DiffBlock>> {
        Box::pin(async move {
            self.diff_requests
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .push(DiffRequest {
                    trees: trees.iter().map(|row| row.run_step_id).collect(),
                    commits: commits.iter().map(|row| row.run_step_id).collect(),
                });
            self.diffs
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .pop_front()
                .unwrap_or(Ok(None))
        })
    }

    /// The next [`script_changed_paths`](FakeIsolator::script_changed_paths) or
    /// [`fail_changed_paths`](FakeIsolator::fail_changed_paths) answer, or the empty set
    /// unscripted; the rows are recorded for
    /// [`changed_path_requests`](FakeIsolator::changed_path_requests) either way (MOD-9 D135).
    pub(super) fn changed_paths_impl<'a>(
        &'a self,
        trees: &'a [RunStepTree],
        commits: &'a [RunStepCommit],
    ) -> IsolatorFuture<'a, ChangedPaths> {
        Box::pin(async move {
            self.changed_path_requests
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .push(DiffRequest {
                    trees: trees.iter().map(|row| row.run_step_id).collect(),
                    commits: commits.iter().map(|row| row.run_step_id).collect(),
                });
            self.changed
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .pop_front()
                .unwrap_or_else(|| Ok(ChangedPaths::default()))
        })
    }

    /// The next [`script_env_files`](FakeIsolator::script_env_files) or
    /// [`fail_env_files`](FakeIsolator::fail_env_files) answer, or the empty set unscripted; the
    /// roots are recorded for [`env_file_requests`](FakeIsolator::env_file_requests) either way.
    /// Touches no filesystem: the paths are synthetic.
    pub(super) fn env_files_impl<'a>(
        &'a self,
        cwd: &'a Path,
        extra_dirs: &'a [PathBuf],
    ) -> IsolatorFuture<'a, EnvFiles> {
        Box::pin(async move {
            self.env_file_requests
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .push((cwd.to_path_buf(), extra_dirs.to_vec()));
            let cancel = self
                .cancel_at_env_files
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .take();
            if let Some((signal, grace)) = cancel {
                signal.send_replace(Signal::Cancel { grace });
            }
            self.env_file_answers
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .pop_front()
                .unwrap_or_else(|| Ok(EnvFiles::default()))
        })
    }

    /// MOD-166 D7: every path but the scripted [`missing_paths`](FakeIsolator::missing_paths),
    /// whatever the repo and commit, and those [`missing_paths_in`](FakeIsolator::missing_paths_in)
    /// names for `repo`; or the scripted [`paths_at_error`](FakeIsolator::paths_at_error) or
    /// [`script_paths_at`](FakeIsolator::script_paths_at) answer. The call is recorded.
    pub(super) fn paths_at_impl<'a>(
        &'a self,
        repo: RepoId,
        commit: &'a str,
        paths: &'a [String],
    ) -> IsolatorFuture<'a, Vec<String>> {
        Box::pin(async move {
            self.paths_at_requests
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .push((repo, commit.to_owned(), paths.to_vec()));
            if let Some(reason) = self
                .paths_at_error
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .clone()
            {
                return Err(IsolateError::Git(reason));
            }
            if let Some(answer) = self
                .paths_at_answer
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .clone()
            {
                return Ok(answer);
            }
            let missing = self
                .missing_paths
                .lock()
                .expect("no panic holds the fake isolator's lock");
            let missing_in = self
                .missing_paths_in
                .lock()
                .expect("no panic holds the fake isolator's lock");
            let in_repo = missing_in.get(&repo);
            Ok(paths
                .iter()
                .filter(|path| {
                    !missing.contains(*path) && !in_repo.is_some_and(|set| set.contains(*path))
                })
                .cloned()
                .collect())
        })
    }

    /// MOD-166 D8: the scripted [`script_pin_view`](FakeIsolator::script_pin_view) answer, or
    /// `None`. The call is recorded.
    pub(super) fn pin_view_impl<'a>(
        &'a self,
        repo: RepoId,
        default_branch: &'a str,
        pinned: &'a str,
        paths: &'a [String],
    ) -> IsolatorFuture<'a, Option<PinView>> {
        Box::pin(async move {
            self.pin_view_requests
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .push((
                    repo,
                    default_branch.to_owned(),
                    pinned.to_owned(),
                    paths.to_vec(),
                ));
            Ok(self
                .pin_view_answer
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .clone())
        })
    }

    /// Nothing was created, so nothing is removed — but the call is still made by the engine and is
    /// still counted, so a case can assert that cleanup happened exactly once, at run end.
    ///
    /// It no longer ticks the **hash** counter (blueprint F-K): a counter two verbs share cannot
    /// answer "how many cleanups", and the synthetic hashes are the other one's job.
    pub(super) fn cleanup_impl<'a>(
        &'a self,
        run: RunId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, ()> {
        Box::pin(async move {
            let _ = trees;
            self.log(IsolatorCall::Cleanup(run));
            self.windows
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .clear();
            // One run per fake in every case, so the run's guards are all of them.
            self.held
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .clear();
            *self
                .cleanups
                .lock()
                .expect("no panic holds the fake isolator's lock") += 1;
            Ok::<(), IsolateError>(())
        })
    }

    /// Nothing was created, so nothing is put back: an empty [`ResetReport`] unless a case
    /// scripted a refusal with [`script_reset_refusal`](FakeIsolator::script_reset_refusal).
    pub(super) fn reset_impl<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, ResetReport> {
        Box::pin(async move {
            self.log(IsolatorCall::Reset(step));
            self.close_window(step, Window::Tree);
            let call = {
                let mut resets = self
                    .resets
                    .lock()
                    .expect("no panic holds the fake isolator's lock");
                *resets += 1;
                *resets
            };
            // MOD-139 M3 T1: a crash before the reset answers (the round's end reset, say).
            if let Some(stalled) = stall_at(&self.reset_stall, call) {
                stalled.notify_one();
                std::future::pending::<()>().await;
            }
            let refusal = self
                .reset_refusals
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .pop_front();
            Ok(match (refusal, trees.first()) {
                (Some(reason), Some(first)) => ResetReport {
                    labelled: Vec::new(),
                    refused: vec![(first.repo_id, reason)],
                },
                _ => ResetReport::default(),
            })
        })
    }

    /// D99: every `shared_serialized` guard a step of `run` holds, dropped; counted.
    pub(super) fn release_impl<'a>(&'a self, run: RunId) -> IsolatorFuture<'a, ()> {
        Box::pin(async move {
            self.log(IsolatorCall::Release(run));
            self.windows
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .clear();
            *self
                .releases
                .lock()
                .expect("no panic holds the fake isolator's lock") += 1;
            let released = {
                let mut held = self
                    .held
                    .lock()
                    .expect("no panic holds the fake isolator's lock");
                let (released, kept) = std::mem::take(&mut *held)
                    .into_iter()
                    .partition::<BTreeMap<_, _>, _>(|((held_run, _), _)| *held_run == run);
                *held = kept;
                released
            };
            // Dropped outside the `std` lock: dropping a guard wakes a waiter.
            drop(released);
            Ok(())
        })
    }

    /// MOD-125 M3 D5a: logged and counted; a scripted refusal answers with the step holding
    /// nothing. Otherwise a `shared_serialized` row retakes `serial` as
    /// `prepare` does (its own guard dropped first, so a second call never waits on itself), held
    /// to the step's `capture`, and the step's tree window reopens. Nothing is minted or reset.
    pub(super) fn reacquire_impl<'a>(
        &'a self,
        run: RunId,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, ()> {
        Box::pin(async move {
            self.log(IsolatorCall::Reacquire(step));
            *self
                .reacquires
                .lock()
                .expect("no panic holds the fake isolator's lock") += 1;
            let refusal = self
                .reacquire_refusals
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .pop_front();
            if let Some(reason) = refusal {
                drop(self.release_step(step));
                return Err(IsolateError::Refused(reason));
            }
            if trees
                .iter()
                .any(|tree| tree.mode == Isolation::SharedSerialized)
            {
                drop(self.release_step(step));
                let guard = Arc::clone(&self.serial).lock_owned().await;
                self.held
                    .lock()
                    .expect("no panic holds the fake isolator's lock")
                    .insert((run, step), guard);
            }
            self.open_window(
                step,
                Window::Tree,
                trees.iter().any(|tree| {
                    matches!(tree.mode, Isolation::Local | Isolation::SharedSerialized)
                }),
            );
            Ok(())
        })
    }

    /// MOD-133 D8: logged and recorded; the next scripted answer, else `Landed` at the
    /// request's last commit (forty `0`s when it has none).
    pub(super) fn land_impl<'a>(
        &'a self,
        request: &'a LandRequest,
    ) -> IsolatorFuture<'a, LandOutcome> {
        Box::pin(async move {
            self.log(IsolatorCall::Land(request.repo));
            self.land_requests
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .push(request.clone());
            let scripted = self
                .land_answers
                .lock()
                .expect("no panic holds the fake isolator's lock")
                .pop_front();
            scripted.unwrap_or_else(|| {
                Ok(LandOutcome::Landed {
                    hash: request
                        .commits
                        .last()
                        .cloned()
                        .unwrap_or_else(|| "0".repeat(40)),
                })
            })
        })
    }
}
