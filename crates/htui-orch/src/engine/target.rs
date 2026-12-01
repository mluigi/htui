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

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use htui_agent::error::DriverError;
use htui_agent::excerpt::excerpt_roots;
use htui_core::model::{
    COLLECT_KEY, COLLECT_POSITION, CollectConsent, CollectSettle, CollectState, Isolation,
    LandOutcome, NewRunCollect, NewRunStep, PREPARE_KEY, PREPARE_POSITION, PremergeReport, Repo,
    RepoBoxPath, RepoId, RequestCollect, Run, RunCollect, RunId, RunStatus, RunStep, RunStepCommit,
    RunStepTree, StepId, StepRole, StepStatus, TargetBinding, TargetKind, UserId,
    collect_confirm_paths, run_branch_name,
};
use htui_core::prompt::DiffBlock;
use htui_core::prompt::excerpt::{RepoRoot, RootSource};
use htui_core::store::{ParkOutcome, StepFence};

use super::{AgentSelector, Engine, EngineError, GraphSource, Isolator, SessionSink, Verifier};
use crate::command::{
    Rest, collect_enabled, not_waiting_to_collect, nothing_to_collect, stale_run, stale_step,
};
use crate::components::components_not_on_target;
use crate::isolate::Clock;
use crate::isolate::{
    ChangedPaths, EnvFiles, FanoutSlot, FolderSync, IsolateError, IsolatorFuture, LandRequest,
    PartTip, PinView, Prepared, ResetReport, RunBranches,
};
use crate::land::short_hash;
use crate::target::collect::{CollectOutcome, CollectRefusal, Consent};
use crate::target::ops::{
    CollectRepo, PlaceRepo, PrepareRepo, RunPlace, TargetOps, TreeSnapshot, no_target_ops,
    run_branch, target_dir,
};
use crate::verify::{VerifierFuture, VerifyReport, VerifyRequest};

/// MOD-47 M3 F2: the pauses between the staging attempts of one repo: five attempts over two
/// minutes, so a short outage of the store or the transport does not fail a finished run.
const STAGE_BACKOFF: [std::time::Duration; 4] = [
    std::time::Duration::from_secs(8),
    std::time::Duration::from_secs(16),
    std::time::Duration::from_secs(32),
    std::time::Duration::from_secs(64),
];

/// Whether a staging refusal may clear by itself: a channel or store failure
/// ([`CollectRefusal::Channel`], [`CollectRefusal::Git`]). Every other refusal (no branch, a
/// bundle over its cap, no bundle store) answers the same on a retry.
fn is_transient(refusal: &CollectRefusal) -> bool {
    matches!(refusal, CollectRefusal::Channel(_) | CollectRefusal::Git(_))
}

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

/// MOD-145 P19: a driven run's scope holds a plain folder, which never leaves this box.
#[must_use]
pub fn folder_not_on_target(repo: &str) -> String {
    format!("`{repo}` is a plain folder: it runs on this box only")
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

/// MOD-47 M3 T6: the run's failure when the enrolled worker could not stage `repo`'s run branch
/// for the person's collect. The run's clone is kept on the worker's disk (F2): it holds the
/// finished work, and no run-end or sweep release removes it.
#[must_use]
pub fn collect_staging_failed(repo: &str, reason: &str) -> String {
    format!("could not stage repo `{repo}` for collect: {reason}")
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
        // MOD-47 M3 D2: an enrolled run its worker holds is staged too, though no other box drives it.
        if row.status != RunStatus::Running || !self.staged(&row).await? {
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
                    // MOD-44 R1 (lane M1 T6): an ending here never reaches `cleanup_now`
                    // either, so its place goes as a refusal's does.
                    self.release_run_host(run).await;
                    return Ok(Some(self.resting(&self.run(run).await?).await?));
                }
                StepStatus::Cancelled => {
                    self.end_run(run, RunStatus::Cancelled, None, self.now())
                        .await?;
                    self.release_run_host(run).await;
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
        // MOD-117 M3 D9: components start on this box only, so a driven run with some is
        // refused before its target opens or anything is seeded.
        if Box::pin(self.has_instances(&row)).await? {
            let failure = components_not_on_target(binding.target.kind);
            return self.prepare_refusal(&row, stage, &failure).await.map(Some);
        }
        // MOD-145 P19: a plain folder is never cloned, so a driven run over one is refused before
        // its target opens or anything is seeded.
        let every_repo = self.parts.store.repos_with_archived(row.project_id).await?;
        if let Some(folder) = row.repo_scope.iter().find_map(|id| {
            every_repo
                .iter()
                .find(|repo| repo.id == *id && !repo.vcs.is_git())
        }) {
            let failure =
                prepare_refused(&binding.target.name, &folder_not_on_target(&folder.name));
            return self.prepare_refusal(&row, stage, &failure).await.map(Some);
        }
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
        // MOD-145: a folder has no branch to seed a target from; it never leaves its box.
        let Some(base_branch) = repo.default_branch.clone() else {
            return Ok(Err(htui_core::model::folder_not_cloneable(&repo.name)));
        };
        let dir = target_dir(run.id, repo.id);
        let request = PrepareRepo {
            run: run.id,
            repo: repo.id,
            base_branch,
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
        // MOD-47 M3 D4: an enrolled worker's own checkout of the repo is where its clones come
        // from (`repo_box_path` of its box); the run's clone is found through `run_collect`.
        if binding.target.kind == TargetKind::Enrolled {
            return Ok(());
        }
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
        self.forget_place(run);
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
        self.sweep_held_runs(&held).await
    }

    /// MOD-44 R1 C-M2: [`Self::sweep_run_hosts`] over a `held` list the caller already read, so
    /// the run-host sweep reads `targets.held()` before building a `Kit` and skips building one
    /// when `held` is empty or fails.
    ///
    /// # Errors
    /// The store's own.
    pub async fn sweep_held_runs(&self, held: &[RunId]) -> Result<Vec<RunId>, EngineError> {
        if self.parts.targets.is_none() || held.is_empty() {
            return Ok(Vec::new());
        }
        let mut released = Vec::new();
        for &run in held {
            let row = self.parts.store.run(run).await?;
            let gone = match &row {
                None => true,
                Some(row) => row.status.is_terminal() && !self.work_kept(row).await?,
            };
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

    /// MOD-47 M3 D3: [`TargetOps::stage_collect`] for every `prepared` repo of `row`. Any answer
    /// leaves the row `prepared` (the person's collect settles it); `Some` is the failure sentence
    /// of the first refusal.
    ///
    /// # Errors
    /// The store's own.
    async fn stage_collects(&self, row: &Run) -> Result<Option<String>, EngineError> {
        let (Some(targets), Some(binding)) = (self.parts.targets, self.binding_of(row).await?)
        else {
            return Ok(None);
        };
        let repos = self.parts.store.repos(row.project_id).await?;
        for collect in self.parts.store.run_collects(row.id).await? {
            if collect.state != CollectState::Prepared {
                continue;
            }
            let request = CollectRepo {
                run: row.id,
                repo: collect.repo_id,
                target_dir: collect.target_dir.clone(),
                run_branch: collect.run_branch.clone(),
                base: collect.base.clone(),
                local_branch: collect.local_branch.clone(),
                extra_confirm_paths: Vec::new(),
                consent: None,
            };
            let mut retries = 0;
            let refusal = loop {
                match Box::pin(targets.stage_collect(&binding, &request)).await {
                    Ok(_) => break None,
                    Err(refusal) if is_transient(&refusal) && retries < STAGE_BACKOFF.len() => {
                        tracing::warn!(
                            run = %row.id, %refusal, retry = retries + 1,
                            "staging a run branch for collect failed; retrying after a pause"
                        );
                        tokio::time::sleep(STAGE_BACKOFF[retries]).await;
                        retries += 1;
                    }
                    Err(refusal) => break Some(refusal),
                }
            };
            if let Some(refusal) = refusal {
                let name = repo_name(&repos, collect.repo_id);
                return Ok(Some(collect_staging_failed(&name, &refusal.to_string())));
            }
        }
        Ok(None)
    }

    /// MOD-47 M3 F2: whether `row` is a run that failed at its `collect` stage because staging
    /// was refused: `failed`, a `collect` stage row, and a repo still `prepared` (the stage's
    /// `await_collect` moves every repo to `waiting`, so one still `prepared` never got
    /// there). Its clone holds the finished work, so neither the run's end nor the run-host
    /// sweep gives the place back.
    pub(super) async fn work_kept(&self, row: &Run) -> Result<bool, EngineError> {
        if row.status != RunStatus::Failed {
            return Ok(false);
        }
        let steps = self.parts.store.run_steps(row.id).await?;
        if !steps.iter().any(|step| is_stage(step, COLLECT_KEY)) {
            return Ok(false);
        }
        Ok(self
            .parts
            .store
            .run_collects(row.id)
            .await?
            .iter()
            .any(|collect| collect.state == CollectState::Prepared))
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
        // MOD-47 M3 D3: before the run parks, each repo's run branch is staged where the person's
        // box can fetch it (the default, `NotNeeded`, is every other target's). A transient
        // refusal is retried with a backoff ([`STAGE_BACKOFF`]); one that stays refused fails the
        // run, but its clone is kept ([`Self::work_kept`]): the finished work is on the worker's
        // disk and neither the run's end nor the run-host sweep deletes it.
        if let Some(failure) = self.stage_collects(row).await? {
            let now = self.now();
            self.parts
                .store
                .interrupt_step(stage, &failure, now)
                .await?;
            self.end_run(run, RunStatus::Failed, Some(&failure), now)
                .await?;
            return self.resting(&self.run(run).await?).await;
        }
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

/// The note a driven run's prompt carries for a repo whose excerpt root could not be copied from
/// its target (MOD-44 P29b): the repo's root is then `no_path`.
#[must_use]
pub fn excerpt_not_copied(repo: &str, target: &str, why: &str) -> String {
    format!("excerpt: repo {repo} could not be copied from target {target}: {why}")
}

/// MOD-44 P28: where a run's trees are worked: this box's isolator, or its place's on the
/// target. Every [`Isolator`] verb is delegated.
#[derive(Debug)]
pub(super) enum RunTrees<'p, I: ?Sized> {
    /// This box's isolator: a local run, or a driven one whose target gives no place.
    Here(&'p I),
    /// The place's isolator, in the run's clones on the target.
    There(Arc<dyn Isolator>),
}

/// One delegated call of [`RunTrees`] or [`RunVerify`]: `$call` with `$inner` bound to the
/// arm's isolator or verifier.
macro_rules! delegate {
    ($self:ident, $ty:ident, |$inner:ident| $call:expr) => {
        match $self {
            $ty::Here($inner) => $call,
            $ty::There($inner) => $call,
        }
    };
}

impl<I: Isolator + ?Sized> Isolator for RunTrees<'_, I> {
    fn prepare<'a>(
        &'a self,
        run: RunId,
        step: StepId,
        scope: &'a [RepoId],
        isolation: Isolation,
        slot: Option<FanoutSlot<'a>>,
    ) -> IsolatorFuture<'a, Prepared> {
        delegate!(self, RunTrees, |inner| inner
            .prepare(run, step, scope, isolation, slot))
    }

    fn capture<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, Vec<RunStepCommit>> {
        delegate!(self, RunTrees, |inner| inner.capture(step, trees))
    }

    fn base<'a>(&'a self, scope: &'a [RepoId]) -> IsolatorFuture<'a, BTreeMap<RepoId, String>> {
        delegate!(self, RunTrees, |inner| inner.base(scope))
    }

    fn pin_view<'a>(
        &'a self,
        repo: RepoId,
        default_branch: &'a str,
        pinned: &'a str,
        paths: &'a [String],
    ) -> IsolatorFuture<'a, Option<PinView>> {
        delegate!(self, RunTrees, |inner| inner.pin_view(
            repo,
            default_branch,
            pinned,
            paths
        ))
    }

    fn run_branches<'a>(
        &'a self,
        branches: &'a BTreeMap<RepoId, String>,
    ) -> IsolatorFuture<'a, BTreeMap<RepoId, String>> {
        delegate!(self, RunTrees, |inner| inner.run_branches(branches))
    }

    fn diff<'a>(
        &'a self,
        trees: &'a [RunStepTree],
        commits: &'a [RunStepCommit],
    ) -> IsolatorFuture<'a, Option<DiffBlock>> {
        delegate!(self, RunTrees, |inner| inner.diff(trees, commits))
    }

    fn changed_paths<'a>(
        &'a self,
        trees: &'a [RunStepTree],
        commits: &'a [RunStepCommit],
    ) -> IsolatorFuture<'a, ChangedPaths> {
        delegate!(self, RunTrees, |inner| inner.changed_paths(trees, commits))
    }

    fn env_files<'a>(
        &'a self,
        cwd: &'a Path,
        extra_dirs: &'a [PathBuf],
    ) -> IsolatorFuture<'a, EnvFiles> {
        delegate!(self, RunTrees, |inner| inner.env_files(cwd, extra_dirs))
    }

    fn paths_at<'a>(
        &'a self,
        repo: RepoId,
        commit: &'a str,
        paths: &'a [String],
    ) -> IsolatorFuture<'a, Vec<String>> {
        delegate!(self, RunTrees, |inner| inner.paths_at(repo, commit, paths))
    }

    fn reconcile<'a>(
        &'a self,
        winner: StepId,
        trees: &'a [RunStepTree],
        siblings: &'a [StepId],
    ) -> IsolatorFuture<'a, Vec<RunStepCommit>> {
        delegate!(self, RunTrees, |inner| inner
            .reconcile(winner, trees, siblings))
    }

    fn reconcile_onto<'a>(
        &'a self,
        winner: StepId,
        trees: &'a [RunStepTree],
        siblings: &'a [StepId],
        onto: Option<RunBranches<'a>>,
    ) -> IsolatorFuture<'a, Vec<RunStepCommit>> {
        delegate!(self, RunTrees, |inner| inner
            .reconcile_onto(winner, trees, siblings, onto))
    }

    fn premerge<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
        parts: &'a [PartTip],
    ) -> IsolatorFuture<'a, PremergeReport> {
        delegate!(self, RunTrees, |inner| inner.premerge(step, trees, parts))
    }

    fn unmerged<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
        heads: &'a [RunStepCommit],
        parts: &'a [PartTip],
    ) -> IsolatorFuture<'a, Vec<StepId>> {
        delegate!(self, RunTrees, |inner| inner
            .unmerged(step, trees, heads, parts))
    }

    fn cleanup<'a>(&'a self, run: RunId, trees: &'a [RunStepTree]) -> IsolatorFuture<'a, ()> {
        delegate!(self, RunTrees, |inner| inner.cleanup(run, trees))
    }

    fn reset<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, ResetReport> {
        delegate!(self, RunTrees, |inner| inner.reset(step, trees))
    }

    fn release<'a>(&'a self, run: RunId) -> IsolatorFuture<'a, ()> {
        delegate!(self, RunTrees, |inner| inner.release(run))
    }

    fn reacquire<'a>(
        &'a self,
        run: RunId,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, ()> {
        delegate!(self, RunTrees, |inner| inner.reacquire(run, step, trees))
    }

    fn land<'a>(&'a self, request: &'a LandRequest) -> IsolatorFuture<'a, LandOutcome> {
        delegate!(self, RunTrees, |inner| inner.land(request))
    }

    fn sync_folders<'a>(
        &'a self,
        step: StepId,
        trees: &'a [RunStepTree],
    ) -> IsolatorFuture<'a, Vec<FolderSync>> {
        delegate!(self, RunTrees, |inner| inner.sync_folders(step, trees))
    }
}

/// MOD-44 P28: where a run's verify commands run: this box's verifier, or its place's.
#[derive(Debug)]
pub(super) enum RunVerify<'p, V: ?Sized> {
    /// This box's verifier.
    Here(&'p V),
    /// The place's verifier, in the run's trees on the target.
    There(Arc<dyn Verifier>),
}

impl<V: Verifier + ?Sized> Verifier for RunVerify<'_, V> {
    fn run<'a>(&'a self, request: VerifyRequest) -> VerifierFuture<'a, Option<VerifyReport>> {
        delegate!(self, RunVerify, |inner| inner.run(request))
    }
}

/// MOD-44 P28: a run's place as the engine works it ([`Engine::place_of`]).
#[derive(Debug)]
pub(super) struct Place<'p, I: ?Sized, V: ?Sized> {
    /// Where its trees are.
    pub(super) trees: RunTrees<'p, I>,
    /// Where its verify commands run.
    pub(super) verify: RunVerify<'p, V>,
    /// The place on the target; `None` on this box.
    pub(super) there: Option<RunPlace>,
}

impl<'a, S, G, I, V, C, A, K> Engine<'a, S, G, I, V, C, A, K>
where
    S: htui_core::store::WorkerStore,
    G: GraphSource,
    I: Isolator + ?Sized,
    V: Verifier + ?Sized,
    C: Clock + ?Sized,
    A: AgentSelector + ?Sized,
    K: SessionSink + ?Sized,
{
    /// The binding of `run`'s target, `None` for a run that names none or whose target row is
    /// gone. Shared by [`Self::place_of`] and `drive_once` (P28, P31).
    ///
    /// # Errors
    /// The store's own.
    pub(super) async fn binding_of(&self, run: &Run) -> Result<Option<TargetBinding>, EngineError> {
        let Some(target) = run.target_id else {
            return Ok(None);
        };
        Ok(htui_core::store::WorkerStore::target_binding(self.parts.store, target).await?)
    }

    /// The places this engine has read, poison or not: a place is a set of handles, never
    /// half-written.
    fn places_held(&self) -> std::sync::MutexGuard<'_, BTreeMap<RunId, Option<RunPlace>>> {
        self.places
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `place` as the engine works it: its isolator and verifier, or this box's.
    fn place_from(&self, place: Option<RunPlace>) -> Place<'a, I, V> {
        match place {
            Some(place) => Place {
                trees: RunTrees::There(Arc::clone(&place.isolator)),
                verify: RunVerify::There(Arc::clone(&place.verifier)),
                there: Some(place),
            },
            None => Place {
                trees: RunTrees::Here(self.parts.isolator),
                verify: RunVerify::Here(self.parts.verifier),
                there: None,
            },
        }
    }

    /// MOD-47 M3 D2: whether `row` is a **staged** run: it writes the `prepare` and `collect`
    /// stage rows and the `run_collect` rows, and works in clones. A driven run is
    /// ([`Run::is_driven`]); so is a run of an `enrolled` target while its worker holds it
    /// (`executing_box_id` is the target box), which `is_driven` does not say. The target's kind is
    /// read once per run.
    ///
    /// # Errors
    /// The store's own.
    pub(super) async fn staged(&self, row: &Run) -> Result<bool, EngineError> {
        if row.is_driven() {
            return Ok(true);
        }
        if row.executing_box_id != Some(row.target_box_id) {
            return Ok(false);
        }
        self.on_enrolled(row).await
    }

    /// Whether `row`'s target is `enrolled`, cached per run.
    async fn on_enrolled(&self, row: &Run) -> Result<bool, EngineError> {
        if row.target_id.is_none() {
            return Ok(false);
        }
        let cached = self.enrolled_kinds().get(&row.id).copied();
        if let Some(enrolled) = cached {
            return Ok(enrolled);
        }
        let enrolled = self
            .binding_of(row)
            .await?
            .is_some_and(|binding| binding.target.kind == TargetKind::Enrolled);
        self.enrolled_kinds().insert(row.id, enrolled);
        Ok(enrolled)
    }

    /// The kinds this engine has read, poison or not.
    fn enrolled_kinds(&self) -> std::sync::MutexGuard<'_, BTreeMap<RunId, bool>> {
        self.enrolled
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The place this engine already read for `run`, if any.
    fn place_cached(&self, run: RunId) -> Option<Place<'a, I, V>> {
        let cached = self.places_held().get(&run).cloned()?;
        Some(self.place_from(cached))
    }

    /// MOD-44 P28: where `run`'s trees and verify commands are. A local run, and a driven one on
    /// an engine with no target operations, is this box's with no read. A driven run reads its
    /// binding and `run_collect` rows, asks the targets for its place over the clones, opens it
    /// when there is one, and the answer is kept for the engine's life (until the run's place is
    /// released). A driven run with no clone yet, before its prepare is done, is this box's,
    /// uncached; after it, a run with no repo is the target's over no clone (R1 O-H1).
    ///
    /// # Errors
    /// The store's own; a gone target, a refused place or a refused open is
    /// [`EngineError::Isolate`] of [`IsolateError::Refused`].
    ///
    /// A cached place answers without a read; the read is boxed, so the walk's frames hold only
    /// the box (the debug stack, MOD-10 M3).
    pub(super) fn place_of<'s>(
        &'s self,
        run: &'s Run,
    ) -> impl Future<Output = Result<Place<'a, I, V>, EngineError>> + 's {
        let cached = self.place_cached(run.id);
        async move {
            match cached {
                Some(place) => Ok(place),
                None => Box::pin(self.place_read(run)).await,
            }
        }
    }

    /// [`Self::place_of`] past its cache.
    async fn place_read(&self, run: &Run) -> Result<Place<'a, I, V>, EngineError> {
        // MOD-47 M3 D2: a staged run's place is its target's, an enrolled run's the worker's own box.
        let staged = self.staged(run).await?;
        let Some(targets) = self.parts.targets.filter(|_| staged) else {
            self.places_held().insert(run.id, None);
            return Ok(self.place_from(None));
        };
        let Some(repos) = self.place_repos(run).await? else {
            return Ok(self.place_from(None));
        };
        let refused = |why: String| EngineError::Isolate(IsolateError::Refused(why));
        let Some(binding) = self.binding_of(run).await? else {
            return Err(refused(target_gone()));
        };
        let place = Box::pin(targets.place(&binding, run.id, &repos))
            .await
            .map_err(refused)?;
        // P28: open once as the place is read; a target that gives none is opened by its
        // prepare and collect only (M1's lifecycle).
        if place.is_some() {
            Box::pin(targets.open(&binding, run.id))
                .await
                .map_err(refused)?;
        }
        self.places_held().insert(run.id, place.clone());
        Ok(self.place_from(place))
    }

    /// [`Self::place_of`] for a site holding only `run`'s id: the cached place, else the run row
    /// read.
    ///
    /// # Errors
    /// As [`Self::place_of`].
    pub(super) fn place_for(
        &self,
        run: RunId,
    ) -> impl Future<Output = Result<Place<'a, I, V>, EngineError>> + '_ {
        let cached = self.place_cached(run);
        async move {
            match cached {
                Some(place) => Ok(place),
                None => {
                    Box::pin(async {
                        let row = self.run(run).await?;
                        self.place_read(&row).await
                    })
                    .await
                }
            }
        }
    }

    /// The place a best-effort release of `run` works on (guards, cleanup): the cached place,
    /// else the targets' [`TargetOps::place_held`] **without an open**, kept by nobody, else
    /// this box's. A failure
    /// is warned and answers this box's: a release never raises, and a run's container is never
    /// started again only to drop its guards.
    pub(super) fn place_held(&self, run: RunId) -> impl Future<Output = Place<'a, I, V>> + '_ {
        let cached = self.place_cached(run);
        async move {
            match cached {
                Some(place) => place,
                None => Box::pin(self.place_held_read(run)).await,
            }
        }
    }

    /// [`Self::place_held`] past its cache.
    async fn place_held_read(&self, run: RunId) -> Place<'a, I, V> {
        let Some(targets) = self.parts.targets else {
            return self.place_from(None);
        };
        let read = async {
            let row = self.run(run).await?;
            // MOD-47 M3 D2: staged, not only driven: an enrolled run has its place too.
            if !self.staged(&row).await? {
                return Ok(None);
            }
            let (Some(repos), Some(binding)) =
                (self.place_repos(&row).await?, self.binding_of(&row).await?)
            else {
                return Ok(None);
            };
            // R1 O-M1, O-L2: kept by nobody, so a place read mid-prepare or after release is
            // never the one the run's next walk gets, and no relay is bound for it.
            Box::pin(targets.place_held(&binding, run, &repos))
                .await
                .map_err(|why| EngineError::Isolate(IsolateError::Refused(why)))
        };
        match read.await {
            Ok(place) => self.place_from(place),
            Err(err) => {
                tracing::warn!(%run, %err, "the run's place could not be read; this box's trees are released");
                self.place_from(None)
            }
        }
    }

    /// `run`'s clones as [`PlaceRepo`]s, from its `run_collect` rows with the repos' names;
    /// `None` before its prepare recorded any.
    ///
    /// MOD-44 R1 O-H1: a run whose scope holds no repo never records one, so with no row its
    /// prepare stage row decides: once it is `done` the place is the target's, over no clone
    /// (empty), and only before that is it `None`.
    async fn place_repos(&self, run: &Run) -> Result<Option<Vec<PlaceRepo>>, EngineError> {
        let collects = self.parts.store.run_collects(run.id).await?;
        if collects.is_empty() {
            let prepared = self
                .parts
                .store
                .run_steps(run.id)
                .await?
                .iter()
                .any(|step| is_stage(step, PREPARE_KEY) && step.status == StepStatus::Done);
            return Ok(prepared.then(Vec::new));
        }
        let repos = self.parts.store.repos(run.project_id).await?;
        Ok(Some(
            collects
                .iter()
                .map(|collect| PlaceRepo {
                    repo: collect.repo_id,
                    name: repo_name(&repos, collect.repo_id),
                    clone: collect.target_dir.clone(),
                })
                .collect(),
        ))
    }

    /// The engine forgets `run`'s place, as its targets do at release.
    pub(super) fn forget_place(&self, run: RunId) {
        self.places_held().remove(&run);
        self.enrolled_kinds().remove(&run);
    }

    /// MOD-44 P31: a driven run's place opened before each of its sessions. Nothing for a run
    /// without a place there (a local run, or a target that gives none: its prepare opened it).
    ///
    /// # Errors
    /// A refused open is a spawn failure ([`DriverError::Spawn`]) of its sentence; the store's
    /// own.
    pub(super) async fn open_for_session(
        &self,
        run: &Run,
        place: &Place<'a, I, V>,
    ) -> Result<(), EngineError> {
        let (Some(_), Some(targets)) = (&place.there, self.parts.targets) else {
            return Ok(());
        };
        let Some(binding) = self.binding_of(run).await? else {
            return Err(EngineError::Driver(DriverError::Spawn(target_gone())));
        };
        Box::pin(targets.open(&binding, run.id))
            .await
            .map_err(|why| EngineError::Driver(DriverError::Spawn(why)))
    }

    /// MOD-44 P19: the launch the probe recorded for `agent` on `run`'s target box (D58's row
    /// rules), or `None` when it was never probed there.
    ///
    /// # Errors
    /// The store's own.
    pub(super) async fn launch_on_target(
        &self,
        run: &Run,
        agent: htui_core::model::AgentId,
    ) -> Result<Option<htui_agent::launch::ResolvedLaunch>, EngineError> {
        let rows = self.parts.graphs.agent_boxes(run.target_box_id).await?;
        Ok(rows
            .iter()
            .find(|row| row.agent_id == agent)
            .and_then(htui_agent::probe::ProbeSnapshot::from_row)
            .and_then(|probe| probe.recorded_launch().cloned()))
    }

    /// MOD-44 Q-3: a `copy` step of a run placed on a target works as a `worktree`; the item is
    /// told so once per run (a note already written since the run was queued is not written
    /// again).
    ///
    /// # Errors
    /// The store's own.
    pub(super) async fn note_copy_on_target(
        &self,
        run: &Run,
        place: &Place<'a, I, V>,
        isolation: Isolation,
        step: StepId,
    ) -> Result<(), EngineError> {
        if isolation != Isolation::Copy || place.there.is_none() {
            return Ok(());
        }
        let Some(item) = run.item_id else {
            return Ok(());
        };
        let body = crate::target::isolate::copy_ran_as_worktree();
        let noted = self
            .parts
            .store
            .notes(item)
            .await?
            .iter()
            .any(|note| note.body == body && note.created_at >= run.queued_at);
        if noted {
            return Ok(());
        }
        self.note(item, body, Some(step), self.now()).await
    }

    /// MOD-44 P29b: the excerpt roots of `run`'s step: [`excerpt_roots`] over this box's
    /// checkouts for a run worked here, and for a run placed on a target over its target box's
    /// clones, each root then a snapshot copied to this box. A root that could not be copied is
    /// `no_path`, with [`excerpt_not_copied`] in `notes`. Returns the roots alongside their
    /// [`TreeSnapshot`] holds so callers keep the directories alive until the pass finishes.
    ///
    /// # Errors
    /// The store's own; the place's ([`Self::place_of`]).
    pub(super) async fn excerpt_roots_of(
        &self,
        run: &Run,
        scope: &[(RepoId, String)],
        trees: &[RunStepTree],
        paths: &[RepoBoxPath],
        notes: &mut Vec<String>,
    ) -> Result<(Vec<RepoRoot>, Vec<TreeSnapshot>), EngineError> {
        let place = self.place_of(run).await?;
        let Some(there) = place.there else {
            return Ok((
                excerpt_roots(scope, trees, paths, self.parts.box_id),
                Vec::new(),
            ));
        };
        // MOD-47 M3 D4: an enrolled worker's `repo_box_path` is its own checkout, not the run's
        // clone, so its roots come from the run's `run_collect` rows.
        let clones;
        let paths = if self.on_enrolled(run).await? {
            let binding = self.binding_of(run).await?;
            let collects = self.parts.store.run_collects(run.id).await?;
            clones = match (binding, self.parts.targets) {
                (Some(binding), Some(targets)) => collects
                    .iter()
                    .map(|collect| RepoBoxPath {
                        repo_id: collect.repo_id,
                        box_id: run.target_box_id,
                        local_path: targets
                            .clone_path(&binding, &collect.target_dir)
                            .to_string_lossy()
                            .into_owned(),
                        updated_at: self.now(),
                    })
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            };
            clones.as_slice()
        } else {
            paths
        };
        let mut roots = excerpt_roots(scope, trees, paths, run.target_box_id);
        let mut snapshots = Vec::new();
        let mut target = None;
        for root in &mut roots {
            if root.source == RootSource::NoPath {
                continue;
            }
            let dir = root.root.to_string_lossy().into_owned();
            match Box::pin(there.snapshots.snapshot(&dir)).await {
                Ok(copy) => {
                    root.root = copy.path().to_path_buf();
                    snapshots.push(copy);
                }
                Err(why) => {
                    if target.is_none() {
                        target = Some(self.target_name(run).await?);
                    }
                    let target = target.as_deref().unwrap_or_default();
                    notes.push(excerpt_not_copied(&root.repo, target, &why));
                    root.root = PathBuf::new();
                    root.source = RootSource::NoPath;
                }
            }
        }
        Ok((roots, snapshots))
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
