//! MOD-132 M2: a driven run's two stage rows and its collect verb.
//!
//! A **driven** run ([`Run::is_driven`]) works on a target this box drives. Before its first node
//! it writes a `prepare` stage row at [`PREPARE_POSITION`] (`Engine::prepare_stage`, P6): each
//! repo of its scope is seeded on the target through [`TargetOps::prepare`], recorded in a
//! `run_collect` row and registered as the target box's checkout (D3). After its last node the
//! run parks at a `collect` stage row at [`COLLECT_POSITION`] (`Engine::arrive_at_collect`,
//! P8), and waits there for a person's collect ([`Engine::request_collect`]), which the driving
//! box runs ([`Engine::collect_run`], P9). Only when every repo is home does the run end `done`,
//! and its integration records are written then, from the collected commits.
//!
//! [`TargetOps::prepare`]: crate::target::ops::TargetOps::prepare

use htui_core::model::{
    COLLECT_KEY, COLLECT_POSITION, CollectConsent, CollectSettle, CollectState, NewRunCollect,
    NewRunStep, PREPARE_KEY, PREPARE_POSITION, Repo, RepoBoxPath, RepoId, RequestCollect, Run,
    RunCollect, RunId, RunStatus, RunStep, RunStepCommit, StepId, StepRole, StepStatus,
    TargetBinding, UserId, collect_confirm_paths, run_branch_name,
};
use htui_core::store::{ParkOutcome, StepFence};

use super::{AgentSelector, Engine, EngineError, GraphSource, Isolator, SessionSink, Verifier};
use crate::command::{
    Rest, collect_enabled, not_waiting_to_collect, nothing_to_collect, stale_run, stale_step,
};
use crate::isolate::Clock;
use crate::land::short_hash;
use crate::target::collect::{CollectOutcome, Consent};
use crate::target::ops::{
    CollectRepo, PrepareRepo, TargetOps, no_target_ops, run_branch, target_dir,
};

/// What [`Engine::collect_run`] did (MOD-132 M2 P9).
#[derive(Debug, Clone, PartialEq)]
pub struct CollectReport {
    /// The run collected.
    pub run: RunId,
    /// Every `run_collect` row of the run after the collect, by repo: each repo's state and its
    /// facts.
    pub repos: Vec<RunCollect>,
    /// Where the run is now: `done` when every repo is home, else still parked.
    pub rest: Rest,
}

/// Whether `step` is the run's stage row keyed `key` ([`RunStep::is_stage`]).
fn is_stage(step: &RunStep, key: &str) -> bool {
    step.is_stage(key)
}

// One named function per sentence (plan P11).

/// The run's failure when prepare could not seed `repo` on `target` (P6 step 4).
#[must_use]
pub fn prepare_failed(repo: &str, target: &str, reason: &str) -> String {
    format!("prepare could not seed repo `{repo}` on target `{target}`: {reason}")
}

/// The run's failure when prepare could not reach the target at all: no target operations, or
/// a target row that is gone.
#[must_use]
pub fn prepare_refused(target: &str, reason: &str) -> String {
    format!("prepare could not reach target `{target}`: {reason}")
}

/// The run's failure over a `failed` prepare row that carries no note (R1 F3).
#[must_use]
pub fn prepare_failed_unnoted() -> String {
    "prepare failed before the run ended".to_owned()
}

/// A driven run's target row is gone.
#[must_use]
pub fn target_gone() -> String {
    "the run's target is gone".to_owned()
}

/// A repo of the run's scope is no longer one of its project's.
#[must_use]
pub fn repo_gone(repo: RepoId) -> String {
    format!("repo {repo} of the run's scope is no longer in its project")
}

/// The item note when the run parks at its collect stage (P8 step 4).
#[must_use]
pub fn waiting_to_collect(repos: &[String], target: &str) -> String {
    format!(
        "waiting to collect {} from target `{target}`",
        repos
            .iter()
            .map(|repo| format!("`{repo}`"))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// The item note of a collected repo whose integration is `local` (P8): the branch moved, and
/// merging it is the person's step.
#[must_use]
pub fn collected_local(repo: &str, branch: &str) -> String {
    format!("collected `{repo}` onto {branch}; merge it when you are ready")
}

/// The item note of a collected repo that integration lands (P9).
#[must_use]
pub fn collected(repo: &str, target: &str, branch: &str, tip: &str) -> String {
    format!(
        "collected `{repo}` from target `{target}` onto {branch} at {}",
        short_hash(tip)
    )
}

/// The item note of a repo whose run branch never moved off its base.
#[must_use]
pub fn nothing_collected(repo: &str, target: &str) -> String {
    format!("nothing to collect of `{repo}` from target `{target}`: its run branch is at its base")
}

/// The item note of a repo whose collect waits for the person's consent.
#[must_use]
pub fn collect_needs_consent(
    repo: &str,
    target: &str,
    tip: &str,
    rewritten_from: Option<&str>,
    config_paths: &[String],
) -> String {
    let mut note = format!(
        "collecting `{repo}` from target `{target}` needs your consent to tip {}",
        short_hash(tip)
    );
    if let Some(from) = rewritten_from {
        note.push_str(&format!(", which rewrites {}", short_hash(from)));
    }
    if !config_paths.is_empty() {
        note.push_str(&format!(
            ", and changes host-executing paths: {}",
            config_paths
                .iter()
                .map(|path| crate::target::collect::display_path(path))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    note
}

/// The item note of a repo whose collect was refused; the run stays waiting and may be collected
/// again.
#[must_use]
pub fn collect_refused(repo: &str, target: &str, reason: &str) -> String {
    format!("collecting `{repo}` from target `{target}` was refused: {reason}")
}

/// `outcome` as the row's settle.
fn settle_of(outcome: CollectOutcome) -> CollectSettle {
    match outcome {
        CollectOutcome::Nothing => CollectSettle::Nothing,
        CollectOutcome::Created { tip }
        | CollectOutcome::Moved { tip, .. }
        | CollectOutcome::Forced { tip, .. } => CollectSettle::Collected { tip },
        CollectOutcome::NeedsConsent {
            tip,
            rewritten_from,
            local_tip,
            config_paths,
        } => CollectSettle::NeedsConsent {
            tip,
            rewritten_from,
            local_tip,
            config_paths,
        },
    }
}

/// The row's stored consent as M1's.
fn consent_of(consent: CollectConsent) -> Consent {
    Consent {
        tip: consent.tip,
        from: consent.from,
        force: consent.force,
        config_paths: consent.config_paths,
    }
}

/// The repo's name among `repos`, else its id.
fn repo_name(repos: &[Repo], repo: RepoId) -> String {
    repos
        .iter()
        .find(|row| row.id == repo)
        .map_or_else(|| repo.to_string(), |row| row.name.clone())
}

impl<S, G, I, V, C, A, K> Engine<'_, S, G, I, V, C, A, K>
where
    S: htui_core::store::WorkerStore,
    G: GraphSource,
    I: Isolator + ?Sized,
    V: Verifier + ?Sized,
    C: Clock + ?Sized,
    A: AgentSelector + ?Sized,
    K: SessionSink + ?Sized,
{
    /// MOD-132 M2 P6: a driven run's `prepare` stage, at the top of every walk. `None` walks on:
    /// the run is not driven or not `running`, or its prepare row is `done` (or is now). `Some`
    /// is the run's rest: prepare was refused and the run ended `failed`, or an earlier prepare
    /// failed or was cancelled.
    ///
    /// R1 F3: the run is `running` here, so a `failed` prepare row is a refusal that died between
    /// its row's write and the run's: the run ends `failed` with the row's note. A `cancelled`
    /// row is a cancel that died before the run's write: the run ends `cancelled`, as the cancel
    /// would have ended it.
    ///
    /// Idempotent: a repo with a `run_collect` row is not seeded again, and a `stopped` or
    /// `running` row a stop or a crash left is carried on. Repos are seeded one after another;
    /// a graceful stop or a cancel halts prepare after the current repo.
    ///
    /// # Errors
    /// The store's own; [`EngineError::Cancelled`] when the run's control asks it to stop.
    pub(super) async fn prepare_stage(&self, run: RunId) -> Result<Option<Rest>, EngineError> {
        let row = self.run(run).await?;
        if !row.is_driven() || row.status != RunStatus::Running {
            return Ok(None);
        }
        let steps = self.parts.store.run_steps(run).await?;
        let stage = match steps.iter().find(|step| is_stage(step, PREPARE_KEY)) {
            Some(stage) => match stage.status {
                StepStatus::Done => return Ok(None),
                StepStatus::Pending | StepStatus::Stopped => {
                    self.move_step(run, stage.id, stage.status, StepStatus::Running, self.now())
                        .await?;
                    stage.id
                }
                StepStatus::Running => stage.id,
                StepStatus::Failed => {
                    let failure = stage
                        .gate_note
                        .clone()
                        .unwrap_or_else(prepare_failed_unnoted);
                    self.end_run(run, RunStatus::Failed, Some(&failure), self.now())
                        .await?;
                    return Ok(Some(self.resting(&self.run(run).await?).await?));
                }
                StepStatus::Cancelled => {
                    self.end_run(run, RunStatus::Cancelled, None, self.now())
                        .await?;
                    return Ok(Some(self.resting(&self.run(run).await?).await?));
                }
                StepStatus::AwaitingApproval | StepStatus::Superseded => {
                    return Ok(Some(self.resting(&row).await?));
                }
            },
            None => {
                let stage = self.stage_row(run, PREPARE_POSITION, PREPARE_KEY).await?;
                self.move_step(
                    run,
                    stage.id,
                    StepStatus::Pending,
                    StepStatus::Running,
                    self.now(),
                )
                .await?;
                stage.id
            }
        };
        self.step_started(&row, stage);

        let Some(target) = row.target_id else {
            return Ok(None);
        };
        let Some(binding) =
            htui_core::store::WorkerStore::target_binding(self.parts.store, target).await?
        else {
            let failure = prepare_refused(&target.to_string(), &target_gone());
            return self.prepare_refusal(&row, stage, &failure).await.map(Some);
        };
        let Some(targets) = self.parts.targets else {
            let failure = prepare_refused(&binding.target.name, &no_target_ops());
            return self.prepare_refusal(&row, stage, &failure).await.map(Some);
        };
        // MOD-44 P11: the run's place on the target exists and runs before anything is seeded.
        if let Err(why) = Box::pin(targets.open(&binding, run)).await {
            let failure = prepare_refused(&binding.target.name, &why);
            return self.prepare_refusal(&row, stage, &failure).await.map(Some);
        }
        let repos = self.parts.store.repos(row.project_id).await?;
        let prepared = self.parts.store.run_collects(run).await?;
        // R1 F5: a crash between `record_prepared` and the upsert left a prepared repo the
        // target box has no checkout of. The upsert is idempotent, so every pass writes it again.
        for collect in &prepared {
            self.register_clone(
                &row,
                &binding,
                targets,
                collect.repo_id,
                &collect.target_dir,
            )
            .await?;
        }
        let local_branch = self.local_branch(&row).await?;
        for &repo in &row.repo_scope {
            if prepared.iter().any(|collect| collect.repo_id == repo) {
                continue;
            }
            if (self.parts.control)(run).signal().is_cancel() {
                return Err(EngineError::Cancelled { run });
            }
            let Some(repo_row) = repos.iter().find(|candidate| candidate.id == repo) else {
                let failure = prepare_refused(&binding.target.name, &repo_gone(repo));
                return self.prepare_refusal(&row, stage, &failure).await.map(Some);
            };
            if let Err(reason) = self
                .prepare_repo(&row, &binding, targets, repo_row, &local_branch)
                .await?
            {
                let failure = prepare_failed(&repo_row.name, &binding.target.name, &reason);
                return self.prepare_refusal(&row, stage, &failure).await.map(Some);
            }
        }
        let now = self.now();
        if !self
            .parts
            .store
            .pass_step(StepFence::Lease(self.parts.owner), stage, None, now)
            .await?
        {
            return Err(stale_step(
                run,
                stage,
                StepStatus::Running,
                StepStatus::Done,
            ));
        }
        Ok(None)
    }

    /// P6 step 2 for one repo: seeded on the target, recorded, and registered as the target box's
    /// checkout. The inner `Err` is the refusal's sentence.
    async fn prepare_repo(
        &self,
        run: &Run,
        binding: &TargetBinding,
        targets: &dyn TargetOps,
        repo: &Repo,
        local_branch: &str,
    ) -> Result<Result<(), String>, EngineError> {
        let dir = target_dir(run.id, repo.id);
        let request = PrepareRepo {
            run: run.id,
            repo: repo.id,
            base_branch: repo.default_branch.clone(),
            remote_url: repo.remote_url.clone(),
            target_dir: dir.clone(),
            run_branch: run_branch(run.id),
        };
        let seeded = match Box::pin(targets.prepare(binding, &request)).await {
            Ok(seeded) => seeded,
            Err(refusal) => return Ok(Err(refusal.to_string())),
        };
        self.parts
            .store
            .record_prepared(
                StepFence::Lease(self.parts.owner),
                &NewRunCollect {
                    run_id: run.id,
                    repo_id: repo.id,
                    target_dir: dir.clone(),
                    run_branch: request.run_branch,
                    base: seeded.base,
                    local_branch: local_branch.to_owned(),
                },
            )
            .await?;
        self.register_clone(run, binding, targets, repo.id, &dir)
            .await?;
        Ok(Ok(()))
    }

    /// D3: the clone at `dir` registered as the target box's checkout of `repo`; idempotent.
    async fn register_clone(
        &self,
        run: &Run,
        binding: &TargetBinding,
        targets: &dyn TargetOps,
        repo: RepoId,
        dir: &str,
    ) -> Result<(), EngineError> {
        htui_core::store::WorkerStore::upsert_repo_box_path(
            self.parts.store,
            &RepoBoxPath {
                repo_id: repo,
                box_id: run.target_box_id,
                local_path: targets
                    .clone_path(binding, dir)
                    .to_string_lossy()
                    .into_owned(),
                updated_at: self.now(),
            },
        )
        .await?;
        Ok(())
    }

    /// P6 step 4: the prepare row fails with `failure`, and so does the run. Nothing ran on the
    /// target yet, so the person starts the item again.
    async fn prepare_refusal(
        &self,
        run: &Run,
        stage: StepId,
        failure: &str,
    ) -> Result<Rest, EngineError> {
        let now = self.now();
        self.parts.store.interrupt_step(stage, failure, now).await?;
        self.end_run(run.id, RunStatus::Failed, Some(failure), now)
            .await?;
        // MOD-44 P11: a refused prepare never reaches `cleanup_now`, so its place goes here.
        self.release_run_host(run.id).await;
        Ok(Rest {
            run: RunStatus::Failed,
            position: None,
            failure: None,
        })
    }

    /// MOD-44 P11: `run`'s place on its target removed, best-effort: a refusal is logged, and
    /// the sweep ([`Self::sweep_run_hosts`]) retries it. Nothing without target operations.
    pub(super) async fn release_run_host(&self, run: RunId) {
        let Some(targets) = self.parts.targets else {
            return;
        };
        if let Err(why) = Box::pin(targets.release(run)).await {
            tracing::warn!(%run, %why, "releasing the run's place on its target failed; the sweep retries it");
        }
    }

    /// MOD-44 P11: releases every place [`TargetOps::held`] answers whose run is gone or
    /// terminal, and answers those runs. A live run's place is kept, so a run reset to `queued`
    /// reuses it at its next prepare. A `held` error is logged and answers an empty list.
    ///
    /// # Errors
    /// The store's own.
    pub async fn sweep_run_hosts(&self) -> Result<Vec<RunId>, EngineError> {
        let Some(targets) = self.parts.targets else {
            return Ok(Vec::new());
        };
        let held = match Box::pin(targets.held()).await {
            Ok(held) => held,
            Err(why) => {
                tracing::warn!(%why, "listing the runs' places on this box's targets failed; nothing is released");
                return Ok(Vec::new());
            }
        };
        let mut released = Vec::new();
        for run in held {
            let gone = self
                .parts
                .store
                .run(run)
                .await?
                .is_none_or(|row| row.status.is_terminal());
            if gone {
                self.release_run_host(run).await;
                released.push(run);
            }
        }
        Ok(released)
    }

    /// P4: the branch collect moves on this box: `htui/item/<key>`, else `htui/run/<run>` when
    /// the item's key makes no branch name.
    async fn local_branch(&self, run: &Run) -> Result<String, EngineError> {
        let item = self.item(Self::item_of(run)?).await?;
        Ok(run_branch_name(&item.key).unwrap_or_else(|_| run_branch(run.id)))
    }

    /// A driven run's stage row `key` at `position`, attempt 1, on no agent.
    async fn stage_row(
        &self,
        run: RunId,
        position: i32,
        key: &str,
    ) -> Result<RunStep, EngineError> {
        Ok(self
            .parts
            .store
            .create_step(NewRunStep {
                id: StepId::new(),
                run_id: run,
                position,
                attempt: 1,
                fanout_index: 0,
                phase_name: key.to_owned(),
                agent_id: None,
                model: None,
                role: StepRole::Stage,
                parent_step_id: None,
                node_key: Some(key.to_owned()),
            })
            .await?)
    }

    /// MOD-132 M2 P8: a driven run past its last node parks at its `collect` stage instead of
    /// ending `done`. A leftover row (a stop or a crash) is re-parked; its `run_collect` rows
    /// become `waiting`, and the item is noted. The walk's trees stay until the run ends.
    ///
    /// A `running` run over a parked or `done` row is a [`Self::collect_run`] that died between
    /// its unpark and the run's end: with every repo home the run ends `done` here, else it is
    /// parked again.
    ///
    /// # Errors
    /// The store's own; [`EngineError::StaleWrite`] when another writer moved the row or the run.
    pub(super) async fn arrive_at_collect(&self, row: &Run) -> Result<Rest, EngineError> {
        let run = row.id;
        let steps = self.parts.store.run_steps(run).await?;
        let stage = match steps.iter().find(|step| is_stage(step, COLLECT_KEY)) {
            Some(stage) => match stage.status {
                StepStatus::Pending | StepStatus::Stopped => {
                    self.move_step(run, stage.id, stage.status, StepStatus::Running, self.now())
                        .await?;
                    stage.id
                }
                StepStatus::Running => stage.id,
                // A collect that died between its unpark and the run's end: every repo home
                // (its commits recorded before the unpark), the run is ended here; repos still
                // to collect park the run again over its row.
                StepStatus::AwaitingApproval if row.status == RunStatus::Running => {
                    let collects = self.parts.store.run_collects(run).await?;
                    if collects.iter().all(|collect| collect.state.is_home()) {
                        return self.end_collected(run, Some(stage.id)).await;
                    }
                    self.park_the_run(run, self.now()).await?;
                    return self.resting(&self.run(run).await?).await;
                }
                // The same collect, dead after its row was `done`.
                StepStatus::Done if row.status == RunStatus::Running => {
                    return self.end_collected(run, None).await;
                }
                _ => return self.resting(&self.run(run).await?).await,
            },
            None => {
                let stage = self.stage_row(run, COLLECT_POSITION, COLLECT_KEY).await?;
                self.move_step(
                    run,
                    stage.id,
                    StepStatus::Pending,
                    StepStatus::Running,
                    self.now(),
                )
                .await?;
                stage.id
            }
        };
        let fence = StepFence::Lease(self.parts.owner);
        self.parts.store.await_collect(fence, run).await?;
        match self.parts.store.park_step(fence, stage).await? {
            ParkOutcome::Parked => {}
            ParkOutcome::StepMoved => {
                return Err(stale_step(
                    run,
                    stage,
                    StepStatus::Running,
                    StepStatus::AwaitingApproval,
                ));
            }
            ParkOutcome::RunMoved => {
                return Err(stale_run(
                    run,
                    RunStatus::Running,
                    RunStatus::AwaitingApproval,
                ));
            }
        }
        if let Some(item) = row.item_id {
            let repos = self.parts.store.repos(row.project_id).await?;
            let names: Vec<String> = row
                .repo_scope
                .iter()
                .map(|repo| repo_name(&repos, *repo))
                .collect();
            let target = self.target_name(row).await?;
            self.note(
                item,
                waiting_to_collect(&names, &target),
                Some(stage),
                self.now(),
            )
            .await?;
        }
        self.resting(&self.run(run).await?).await
    }

    /// The run's target's name, else its id (a row that is gone).
    async fn target_name(&self, run: &Run) -> Result<String, EngineError> {
        let Some(target) = run.target_id else {
            return Ok(String::new());
        };
        Ok(
            htui_core::store::WorkerStore::target_binding(self.parts.store, target)
                .await?
                .map_or_else(|| target.to_string(), |binding| binding.target.name),
        )
    }

    /// MOD-132 M2 P10: a person's collect request on a driven run waiting at its `collect`
    /// stage, as the store's compare-and-set: every repo still to collect becomes `requested`,
    /// with its consent out of `consents`. Answers how many repos were requested; the driving
    /// box collects them ([`Self::collect_run`]).
    ///
    /// R1 F2: a run parked at its `collect` row whose every repo is already home (a collect that
    /// died before its unpark) answers `0`, not a refusal, so the driving box's collect finishes
    /// it through its all-home end.
    ///
    /// # Errors
    /// [`EngineError::NotCollecting`] when the run is not waiting
    /// ([`not_waiting_to_collect`]) or has no repo to collect ([`nothing_to_collect`]); the
    /// store's own.
    pub async fn request_collect(
        &self,
        run: RunId,
        consents: &[(RepoId, CollectConsent)],
        user: UserId,
    ) -> Result<usize, EngineError> {
        match self
            .parts
            .store
            .request_collect(run, consents, user, self.now())
            .await?
        {
            RequestCollect::Requested(moved) => Ok(moved),
            RequestCollect::RunNotWaiting => Err(EngineError::NotCollecting {
                run,
                why: not_waiting_to_collect(self.run(run).await?.status),
            }),
            RequestCollect::NothingToCollect if self.home_at_collect(run).await? => Ok(0),
            RequestCollect::NothingToCollect => Err(EngineError::NotCollecting {
                run,
                why: nothing_to_collect(),
            }),
        }
    }

    /// R1 F2: whether `run` is parked at its `collect` row with at least one `run_collect` row,
    /// every one home: a collect that settled every repo and died before its unpark.
    async fn home_at_collect(&self, run: RunId) -> Result<bool, EngineError> {
        if self.run(run).await?.status != RunStatus::AwaitingApproval {
            return Ok(false);
        }
        let parked =
            self.parts.store.run_steps(run).await?.iter().any(|step| {
                is_stage(step, COLLECT_KEY) && step.status == StepStatus::AwaitingApproval
            });
        if !parked {
            return Ok(false);
        }
        let collects = self.parts.store.run_collects(run).await?;
        Ok(!collects.is_empty() && collects.iter().all(|collect| collect.state.is_home()))
    }

    /// MOD-132 M2 P9: collects every `requested` repo of a driven run waiting at its `collect`
    /// stage, under the run's lease. Each repo's outcome is settled on its row with an item
    /// note. When every repo is home, the collected tips are the collect row's commits, the run
    /// unparks, the row is `done`, and the run ends `done` (its capture, then its integration
    /// records), its trees are cleaned up and its integrations land. Otherwise the run stays
    /// parked and its lease goes back.
    ///
    /// # Errors
    /// [`EngineError::NotCollecting`] for a run that is not driven
    /// ([`not_driven`](crate::command::not_driven)) or not waiting at its `collect` stage
    /// ([`not_waiting_to_collect`]): [`collect_enabled`]'s refusals; the lease's refusals
    /// ([`EngineError::LeaseHeld`], [`EngineError::RunStatus`]); the store's own.
    pub async fn collect_run(&self, run: RunId) -> Result<CollectReport, EngineError> {
        let row = self.run(run).await?;
        let steps = if row.is_driven() {
            self.parts.store.run_steps(run).await?
        } else {
            Vec::new()
        };
        collect_enabled(&row, &steps)?;
        let Some(stage) = steps
            .iter()
            .find(|step| is_stage(step, COLLECT_KEY))
            .cloned()
        else {
            return Err(EngineError::NotCollecting {
                run,
                why: not_waiting_to_collect(row.status),
            });
        };
        let until = self.take_lease(run).await?;
        self.walk_leased(run, until, Box::pin(self.collect_leased(&row, &stage)))
            .await
    }

    /// [`Self::collect_run`] under the lease: P9 steps 3 to 5.
    async fn collect_leased(
        &self,
        row: &Run,
        stage: &RunStep,
    ) -> Result<CollectReport, EngineError> {
        let run = row.id;
        let fence = StepFence::Lease(self.parts.owner);
        let project = self.project_row(row.project_id).await?;
        let repos = self.parts.store.repos(row.project_id).await?;
        let binding = match row.target_id {
            Some(target) => {
                htui_core::store::WorkerStore::target_binding(self.parts.store, target).await?
            }
            None => None,
        };
        let target = binding.as_ref().map_or_else(
            || row.target_id.map_or_else(String::new, |id| id.to_string()),
            |binding| binding.target.name.clone(),
        );
        let local: Vec<RepoId> = Self::snapshot_of(row).map_or_else(
            |_| Vec::new(),
            |snapshot| {
                row.repo_scope
                    .iter()
                    .copied()
                    .filter(|repo| !snapshot.integrate.contains_key(repo))
                    .collect()
            },
        );
        // An unreadable `collect_confirm_paths` refuses every requested repo: nothing is
        // collected under a rule the project did not say.
        let confirm = collect_confirm_paths(&project.settings);
        // MOD-44 P11: one open before the first collect; a refusal settles every requested repo
        // `refused` with its sentence, so the run stays parked and can be collected again.
        let opened = match (&binding, self.parts.targets) {
            (Some(binding), Some(targets)) => Box::pin(targets.open(binding, run)).await,
            _ => Ok(()),
        };
        for collect in self.parts.store.run_collects(run).await? {
            if collect.state != CollectState::Requested {
                continue;
            }
            let name = repo_name(&repos, collect.repo_id);
            let settle = match (&confirm, &binding, self.parts.targets) {
                (Err(reason), ..) => CollectSettle::Refused {
                    reason: reason.clone(),
                },
                (_, Some(_), Some(_)) if opened.is_err() => CollectSettle::Refused {
                    reason: opened.clone().err().unwrap_or_default(),
                },
                (_, None, _) => CollectSettle::Refused {
                    reason: target_gone(),
                },
                (_, _, None) => CollectSettle::Refused {
                    reason: no_target_ops(),
                },
                (Ok(extra), Some(binding), Some(targets)) => {
                    let request = CollectRepo {
                        run,
                        repo: collect.repo_id,
                        target_dir: collect.target_dir.clone(),
                        run_branch: collect.run_branch.clone(),
                        base: collect.base.clone(),
                        local_branch: collect.local_branch.clone(),
                        extra_confirm_paths: extra.clone(),
                        consent: collect.consent.clone().map(consent_of),
                    };
                    match Box::pin(targets.collect(binding, &request)).await {
                        Ok(outcome) => settle_of(outcome),
                        Err(refusal) => CollectSettle::Refused {
                            reason: refusal.to_string(),
                        },
                    }
                }
            };
            let now = self.now();
            if !self
                .parts
                .store
                .settle_collect(fence, run, collect.repo_id, &settle, now)
                .await?
            {
                tracing::warn!(%run, repo = %collect.repo_id, "the collect row moved under this collect; it is not noted");
                continue;
            }
            if let Some(item) = row.item_id {
                let note = match &settle {
                    CollectSettle::Collected { .. } if local.contains(&collect.repo_id) => {
                        collected_local(&name, &collect.local_branch)
                    }
                    CollectSettle::Collected { tip } => {
                        collected(&name, &target, &collect.local_branch, tip)
                    }
                    CollectSettle::Nothing => nothing_collected(&name, &target),
                    CollectSettle::NeedsConsent {
                        tip,
                        rewritten_from,
                        config_paths,
                        ..
                    } => collect_needs_consent(
                        &name,
                        &target,
                        tip,
                        rewritten_from.as_deref(),
                        config_paths,
                    ),
                    CollectSettle::Refused { reason } => collect_refused(&name, &target, reason),
                };
                self.note(item, note, Some(stage.id), now).await?;
            }
        }

        let collects = self.parts.store.run_collects(run).await?;
        if !collects.iter().all(|collect| collect.state.is_home()) {
            return Ok(CollectReport {
                run,
                repos: collects,
                rest: self.resting(&self.run(run).await?).await?,
            });
        }
        let commits: Vec<RunStepCommit> = collects
            .iter()
            .filter(|collect| collect.state == CollectState::Collected)
            .map(|collect| RunStepCommit {
                run_step_id: stage.id,
                repo_id: collect.repo_id,
                before_hash: collect.base.clone(),
                after_hash: collect.tip.clone(),
            })
            .collect();
        if !commits.is_empty() {
            self.parts
                .store
                .record_commits(fence, stage.id, &commits)
                .await?;
        }
        if !self.unpark(row, self.now()).await? {
            return Err(stale_run(
                run,
                RunStatus::AwaitingApproval,
                RunStatus::Running,
            ));
        }
        let rest = self.end_collected(run, Some(stage.id)).await?;
        Ok(CollectReport {
            run,
            repos: collects,
            rest,
        })
    }

    /// The end of a collect that brought every repo home, the run already unparked: its
    /// `collect` row (`stage`, when still parked) `done`, the run `done` (its capture, then its
    /// integration records from the row's commits), its trees cleaned up and its integrations
    /// landed. [`Self::arrive_at_collect`] finishes the same way a collect that died part-way.
    async fn end_collected(&self, run: RunId, stage: Option<StepId>) -> Result<Rest, EngineError> {
        let now = self.now();
        if let Some(stage) = stage {
            self.move_step(
                run,
                stage,
                StepStatus::AwaitingApproval,
                StepStatus::Done,
                now,
            )
            .await?;
        }
        self.end_run(run, RunStatus::Done, None, now).await?;
        self.cleanup_walk(run).await?;
        if let Err(err) = Box::pin(self.land(Some(run))).await {
            tracing::warn!(%run, %err, "landing the collected run failed; the sweep retries it");
        }
        Ok(Rest {
            run: RunStatus::Done,
            position: None,
            failure: None,
        })
    }
}

/// [`Engine::sweep_run_hosts`] over a `FakeOrchestrator`'s parts (MOD-44 P11), as
/// [`collect_run_fake`](super::collect_run_fake) builds its engine.
///
/// # Errors
/// As [`Engine::sweep_run_hosts`].
#[cfg(feature = "test-support")]
pub async fn sweep_run_hosts_fake(
    orch: &crate::fake::FakeOrchestrator,
) -> Result<Vec<RunId>, EngineError> {
    let graphs = orch.graphs();
    let driver = |_candidate: &htui_core::model::SnapshotCandidate, key: &super::SessionKey<'_>| {
        orch.driver_for_key(key)
    };
    let scrubber = crate::secrets::RunSecrets::new(orch.secret_source());
    let engine = Engine::new(super::fake_parts(orch, &graphs, &driver, &scrubber).await?);
    engine.sweep_run_hosts().await
}
