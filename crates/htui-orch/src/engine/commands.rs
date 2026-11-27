//! Commands: enqueue and claim, refusals, gate answers, retries, fan-out selection, promotion,
//! openings, accept and unblock, close-out and cancel.

use super::*;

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
    /// §6.2's `run`/`queue` up to the claim (MOD-4 plan D186, blueprint F-I): read the item's
    /// graph once, resolve the target cascade and refuse a target that cannot run here (MOD-130
    /// M2 P10, P11), then refuse tags missing on the box the work runs on, then resolve the graph
    /// against that box and refuse rung 4, each refusal onto the item (MOD-130 M3 P2, D9), and
    /// create the run `queued` on the target, naming this box its driver when the work runs on
    /// another box (D8, P1). `create_run` moves the item `open | failed -> queued` in its own
    /// transaction, so it admits one run per item and no item lock is needed.
    ///
    /// `pub` so milestone 6's `run_worker` can take the run's lock between this and
    /// [`Self::claim`]: `StartRun` is exactly the two, in that order.
    ///
    /// `workspace` is recorded as `run.workspace_id` (MOD-125 D3): the workspace the run is
    /// started from, which a workspace stop gates at the claim.
    ///
    /// # Errors
    /// [`EngineError::TargetRefused`] (MOD-130 M2 P10: the cascade's target cannot run here, after
    /// its note on the item, before the tags and rung 4 (M3 P2); R1 L2: a retired one with no
    /// note), [`EngineError::MissingTags`] (`R-ORCH-10` on the target box, after its note on the
    /// item, before resolution), [`EngineError::Resolve`] (rung 4, after its note on the item; or
    /// `NoGraph`, before the target is resolved), the store's
    /// `Constraint` ([`scope_row_run_workspace`](htui_core::store::scope_row_run_workspace)) for a
    /// scope-row item started from another workspace (R1 L3: before the tags, nothing written),
    /// and the store's refusals, among them `create_run`'s for a target retired since it was read
    /// (P8).
    pub async fn enqueue(
        &self,
        item: ItemId,
        mode: htui_core::model::RunMode,
        repo_scope: Option<Vec<RepoId>>,
        workspace: Option<WorkspaceId>,
    ) -> Result<RunId, EngineError> {
        Box::pin(self.enqueue_on(item, mode, repo_scope, workspace, None))
            .await
            .map(|run| run.id)
    }

    /// [`Self::enqueue`] with [`Command::StartRun`]'s `on` (MOD-43 M1, P6): `Some(b)` skips the
    /// cascade and takes machine `b`'s `local` target
    /// ([`box_target`](htui_core::store::WorkerStore::box_target)), recorded as
    /// [`Picked`](htui_core::model::TargetSource::Picked), and its refusals write nothing to the
    /// item (P8). `None` is [`Self::enqueue`].
    ///
    /// Answers the run row `create_run` wrote (MOD-43 M1 R1b): its
    /// [`driver`](htui_core::model::Run::driver) and `queued_at` decide what a start does next
    /// without a read after the write, whose failure would read a run queued for another box as
    /// this box's to claim.
    ///
    /// # Errors
    /// [`Self::enqueue`]'s, and `box_target`'s refusal of a box that is not this user's machine
    /// (unknown or another user's: `NotFound`; a container: `Constraint`), before anything is
    /// written.
    pub async fn enqueue_on(
        &self,
        item: ItemId,
        mode: htui_core::model::RunMode,
        repo_scope: Option<Vec<RepoId>>,
        workspace: Option<WorkspaceId>,
        on: Option<BoxId>,
    ) -> Result<Run, EngineError> {
        Box::pin(self.enqueue_with(item, mode, repo_scope, None, workspace, on)).await
    }

    /// MOD-12 D6, D7: [`Self::enqueue`] for the queue runner — an `auto` run over the item's
    /// default scope, recorded under `batch`. `create_run` refuses a closed or unknown batch.
    ///
    /// # Errors
    /// [`Self::enqueue`]'s.
    pub async fn enqueue_in_batch(
        &self,
        item: ItemId,
        batch: BatchId,
        workspace: Option<WorkspaceId>,
    ) -> Result<RunId, EngineError> {
        Box::pin(self.enqueue_with(
            item,
            htui_core::model::RunMode::Auto,
            None,
            Some(batch),
            workspace,
            None,
        ))
        .await
        .map(|run| run.id)
    }

    /// MOD-133 F2 L5: the queue runner could not start a run of `item` for `reason` (an
    /// `IntegrateRefused` sentence, which writes nothing itself and leaves the item `open` and
    /// queued): one note on the item, ``the queue cannot start a run: <reason>``, by this engine's
    /// user on this box. The runner calls it once per batch and reason.
    ///
    /// # Errors
    /// The store's own.
    pub async fn note_queue_refusal(&self, item: ItemId, reason: &str) -> Result<(), EngineError> {
        self.note(
            item,
            format!("the queue cannot start a run: {reason}"),
            None,
            self.now(),
        )
        .await
    }

    /// The body `enqueue` had, with `batch_id` threaded into `NewRun` (MOD-12 D7) and the
    /// picker's box `picked` (MOD-43 M1, P6): `Some` takes that machine's `local` target in place
    /// of the cascade, and its refusals write nothing (P8): the target row is created
    /// ([`box_target`](htui_core::store::WorkerStore::box_target)) only once every refusal has
    /// passed, right before `create_run` (R1b). Answers the row `create_run` wrote.
    pub(super) async fn enqueue_with(
        &self,
        item: ItemId,
        mode: htui_core::model::RunMode,
        repo_scope: Option<Vec<RepoId>>,
        batch: Option<BatchId>,
        workspace: Option<WorkspaceId>,
        picked: Option<BoxId>,
    ) -> Result<Run, EngineError> {
        let item = self.item(item).await?;
        // MOD-144 (PD1): `create_run`'s own law first (`startable`: `open` and no live graph run),
        // so neither the tag check nor rung 4 writes a note on, or blocks, an item some live run
        // already holds, and a refused item writes no note (D98). `create_run` re-checks it under
        // the item lock and stays the authority (MOD-7 D98). This read takes no lock; a run
        // another box creates after it is caught by the refusals' own `block_if_idle`.
        crate::command::start_enabled(&item, &self.parts.store.runs(item.id).await?)?;
        // MOD-130 M2 R1 L3: a scope row's runs carry its own workspace (MOD-147 D8). Another one is
        // `create_run`'s refusal, answered here before anything writes, so the cascade never
        // resolves (or refuses) a target for a run that could not be created.
        let project = self.project_row(item.project_id).await?;
        htui_core::store::run_workspace_for(project.owner_workspace_id, workspace).map_err(
            |asked| {
                StoreError::Constraint(htui_core::store::scope_row_run_workspace(
                    &project.slug,
                    asked,
                ))
            },
        )?;
        // MOD-130 M3 P3: the graph is read once. Its `target_id` is the workflow level of the
        // cascade, and the same read is resolved below, so the two never come from different
        // graph revisions.
        let graph = graph::read_graph(self.parts.graphs, &item).await?;
        // MOD-130 M2 P2, P11: before the tags and resolution (M3 P2), and before `create_run`,
        // which re-reads the chosen target under its own lock (P8). MOD-43 M1 (P6): a box from
        // the picker names its machine's `local` target instead, read or built in memory here
        // and written only once nothing refused the start (R1b).
        let (mut chosen, binding) = match picked {
            Some(machine) => {
                let binding = self.picked_binding(machine).await?;
                let chosen = htui_core::model::ResolvedTarget {
                    target: binding.target.id,
                    source: htui_core::model::TargetSource::Picked,
                };
                (chosen, binding)
            }
            None => {
                let chosen = self
                    .cascade_target(&item, &project, workspace, graph.graph.target_id)
                    .await?;
                let binding =
                    htui_core::store::WorkerStore::target_binding(self.parts.store, chosen.target)
                        .await?
                        .ok_or_else(|| StoreError::NotFound {
                            entity: "target",
                            id: chosen.target.to_string(),
                        })?;
                (chosen, binding)
            }
        };
        let machine = picked;
        let picked = machine.is_some();
        if let Some(refusal) =
            htui_core::model::run_start_refusal(&binding, self.parts.box_id, self.runnable)
        {
            return Err(self
                .refuse_target(&item, refusal, chosen.source, picked)
                .await?);
        }
        // MOD-130 M3 D9: the box the work runs on, whose tags and `agent_box` rows decide.
        let on = htui_core::model::runs_on(&binding, self.parts.box_id);
        // R-ORCH-10 at queue time (MOD-7 milestone 3, D79): before resolution, so an item that
        // lacks tags *and* has no candidate is refused for the tags, the cheaper fact, read on
        // the target box (MOD-130 M3 D9).
        let missing = self.parts.graphs.missing_tags(item.id, on).await?;
        if !missing.is_empty() {
            return Err(self.refuse_missing_tags(&item, missing, picked).await?);
        }
        let resolved = match graph::resolve_with(
            self.parts.store,
            self.parts.graphs,
            &item,
            graph,
            mode,
            &self.parts.app,
            repo_scope.as_deref(),
            on,
            workspace,
        )
        .await
        {
            Ok(resolved) => resolved,
            Err(ResolveError::NoCandidate { phase }) => {
                return Err(self.refuse_rung_four(&item, phase, picked).await?.into());
            }
            Err(err) => return Err(err.into()),
        };
        // MOD-43 M1 (P7): a `local` target on another machine runs in that machine's checkout of
        // every repo of the scope. A local run on this box is not checked: its isolator refuses.
        if binding.target.kind == htui_core::model::TargetKind::Local
            && on != self.parts.box_id
            && let Some(refusal) = self
                .no_checkout(&binding, on, item.project_id, &resolved.repo_scope)
                .await?
        {
            return Err(self
                .refuse_target(&item, refusal, chosen.source, picked)
                .await?);
        }

        // MOD-43 M1 R1b (P8): every refusal passed, so the picked machine's `local` target is
        // written now (or read, when it was bound already). `create_run` re-reads it under its
        // own lock, as any chosen target.
        if let Some(machine) = machine {
            chosen.target = htui_core::store::WorkerStore::box_target(self.parts.store, machine)
                .await?
                .id;
        }

        let now = self.now();
        let id = RunId::new();
        // `create_run` refuses an item that is not `open` or has a live graph run, under its lock
        // (MOD-144); the check above is its mirror.
        let run = self
            .parts
            .store
            .create_run(NewRun {
                workspace_id: workspace,
                id,
                project_id: item.project_id,
                item_id: item.id,
                mode,
                target_box_id: on,
                executing_box_id: htui_core::model::driver_of(&binding, self.parts.box_id),
                started_by: self.parts.user,
                graph_snapshot: resolved.snapshot,
                repo_scope: resolved.repo_scope,
                queued_at: now,
                batch_id: batch,
                target: Some(chosen),
                parent_run_id: None,
                parent_step_id: None,
            })
            .await?;
        Ok(run)
    }

    /// MOD-43 M1 R1b (P6, P8): the binding of machine `machine`'s `local` target, for a picked
    /// start's refusals, with nothing written: the bound row when there is one, else the row
    /// [`box_target`](htui_core::store::WorkerStore::box_target) would create, in memory (a fresh
    /// id, the first of [`box_target_names`](htui_core::model::box_target_names)). `bound` and
    /// `host` are the machine's row.
    ///
    /// # Errors
    /// `box_target`'s refusals: `NotFound` for a box that is not this user's, `Constraint` with
    /// [`box_target_refused`](htui_core::store::traits::box_target_refused)'s sentence for a
    /// container; the store's own.
    pub(super) async fn picked_binding(
        &self,
        machine: BoxId,
    ) -> Result<htui_core::model::TargetBinding, EngineError> {
        let store = self.parts.store;
        let row = htui_core::store::WorkerStore::box_row(store, machine)
            .await?
            .filter(|row| row.user_id == self.parts.user)
            .ok_or_else(|| StoreError::NotFound {
                entity: "box",
                id: machine.to_string(),
            })?;
        if row.kind == htui_core::model::BoxKind::Container {
            return Err(
                StoreError::Constraint(htui_core::store::traits::box_target_refused(&row.hostname))
                    .into(),
            );
        }
        let target = match htui_core::store::WorkerStore::local_target(store, machine).await? {
            Some(target) => target,
            None => {
                let now = self.now();
                let [name, _] = htui_core::model::box_target_names(&row.hostname, machine);
                htui_core::model::Target {
                    id: htui_core::model::TargetId::new(),
                    name,
                    kind: htui_core::model::TargetKind::Local,
                    locator: Value::Object(serde_json::Map::new()),
                    box_id: Some(machine),
                    probed_at: None,
                    probed_by: None,
                    probe_error: None,
                    image_digest: None,
                    retired_at: None,
                    created_at: now,
                    updated_at: now,
                }
            }
        };
        Ok(htui_core::model::TargetBinding {
            target,
            bound: Some(row.clone()),
            host: Some(row),
        })
    }

    /// MOD-43 M1 (P7): [`TargetRefusal::NoCheckout`](htui_core::model::TargetRefusal::NoCheckout)
    /// when some repo of `scope` has no `repo_box_path` row on machine `on`, the missing repos
    /// named through the project's repos in scope order (a repo of another project by its id),
    /// else `None`.
    pub(super) async fn no_checkout(
        &self,
        binding: &htui_core::model::TargetBinding,
        on: BoxId,
        project: ProjectId,
        scope: &[RepoId],
    ) -> Result<Option<htui_core::model::TargetRefusal>, EngineError> {
        // R1b: the box's checkouts in one read, not one read per repo of the scope.
        let paths = htui_core::store::WorkerStore::repo_paths(self.parts.store, on).await?;
        let missing: Vec<RepoId> = scope
            .iter()
            .copied()
            .filter(|&repo| !paths.iter().any(|path| path.repo_id == repo))
            .collect();
        if missing.is_empty() {
            return Ok(None);
        }
        let repos = htui_core::store::WorkerStore::repos(self.parts.store, project).await?;
        let name = |id: RepoId| {
            repos
                .iter()
                .find(|repo| repo.id == id)
                .map_or_else(|| id.to_string(), |repo| repo.name.clone())
        };
        let host = binding
            .host
            .as_ref()
            .or(binding.bound.as_ref())
            .map_or_else(|| on.to_string(), |machine| machine.hostname.clone());
        Ok(Some(htui_core::model::TargetRefusal::NoCheckout {
            name: binding.target.name.clone(),
            host,
            repos: missing.into_iter().map(name).collect(),
        }))
    }

    /// §6.2's `run`/`queue`: [`Self::enqueue_on`], then [`Self::claim`] (MOD-4 plan D186). A run
    /// another box drives (a machine picked or cascaded to, MOD-43 M1, P9) is answered `queued`
    /// and never claimed here: its machine claims it. The driver is the enqueued row's, so no
    /// read after the write decides it (R1b).
    pub(super) async fn start_run(
        &self,
        item: ItemId,
        mode: htui_core::model::RunMode,
        repo_scope: Option<Vec<RepoId>>,
        workspace: Option<WorkspaceId>,
        on: Option<BoxId>,
    ) -> Result<CommandOutcome, EngineError> {
        let run = self
            .enqueue_on(item, mode, repo_scope, workspace, on)
            .await?;
        if run.driver() != self.parts.box_id {
            return Ok(CommandOutcome::Started {
                run: run.id,
                rest: Rest {
                    run: RunStatus::Queued,
                    position: None,
                    failure: None,
                },
            });
        }
        self.claim(run.id).await
    }

    /// Plan D84: `claim_run`, then the leased walk — `start_run`'s tail, factored out so a run a
    /// refusal left `queued` can be re-attempted. No [`Command`] variant carries it (ANA-2 §6.2
    /// has none): `htui`'s `run_worker` calls it after [`Self::enqueue`] for `StartRun`, and again
    /// for a run a refusal left `queued` once a walk of that process rests (MOD-4 plan D186).
    ///
    /// The walk runs under the lease's heartbeat, which sleeps on `tokio::time`: the caller needs
    /// a Tokio runtime with the time driver enabled (blueprint H-3).
    ///
    /// # Errors
    /// [`EngineError::ClaimRefused`] naming the rule when the box is full or the scope overlaps, or
    /// the run's workspace is stopped (MOD-125 D5), the run then left `queued` with nothing
    /// written; [`EngineError::MissingTags`] when the run's item needs tags the run's target box
    /// lacks (MOD-130 M3 D9), after `claim_run` failed the run and blocked its item in its
    /// transaction and this engine wrote the note afterwards in a separate call, outside that
    /// transaction (`R-ORCH-10`, MOD-7 milestone 3 D85, as rung 4 does). If the walk is preempted
    /// or a store call fails in between, the run stays `failed` and the item `blocked` without the
    /// note, and `run.failure` (`missing_tags_failure`'s sentence) is the lasting record;
    /// [`EngineError::LeaseLost`] when another orchestrator takes the lease mid-walk; every other
    /// [`EngineError`] the walk raises.
    pub async fn claim(&self, run: RunId) -> Result<CommandOutcome, EngineError> {
        let now = self.now();
        let sent = tokio::time::Instant::now();
        let ttl = self.lease_times().ttl;
        // Anything but `Admitted` is a refusal. `MissingTags` is `R-ORCH-10`'s: `claim_run`
        // already failed the run and blocked its item, and the engine adds the note (D78). The
        // four verdicts named in the last arm are ANA-2 §4.7's admission, not claimable, box full
        // or overlap (plan D83), and MOD-125 D5's stopped workspace, which wrote nothing and left
        // the run as it was.
        let claim = self
            .parts
            .store
            .claim_run(run, self.parts.box_id, self.parts.owner, now, ttl)
            .await?;
        match claim {
            Claim::Admitted => {}
            // Its own arm, never `ClaimRefused`, so it can never reach the worker as a refusal
            // and be re-queued (`htui/src/run_worker.rs`'s two re-queue arms, blueprint H-3).
            Claim::MissingTags { missing } => {
                let item = Self::item_of(&self.run(run).await?)?;
                self.note(item, missing_tags_failure(&missing), None, now)
                    .await?;
                return Err(EngineError::MissingTags {
                    item,
                    run: Some(run),
                    missing,
                });
            }
            // Named, not a catch-all: a new `Claim` verdict is a compile error here until it is
            // sorted into a refusal or not (blueprint R-43).
            claim @ (Claim::NotClaimable
            | Claim::WorkspaceStopped { .. }
            | Claim::SlotFull { .. }
            | Claim::Overlaps { .. }) => {
                return Err(EngineError::ClaimRefused { run, claim });
            }
        }

        // `sent` was read before the claim was sent, so `sent + ttl` is a fence the store's
        // expiry cannot precede (MOD-40 plan OQ-2), on tokio's monotonic clock, which no
        // wall-clock step moves (MOD-41 plan D3). `now` only stamps the rows.
        let rest = self
            .walk_leased(run, self.lease_until(sent), self.run_to_rest(run))
            .await?;
        Ok(CommandOutcome::Started { run, rest })
    }

    /// Plan D62's rung 4 at `StartRun`: no run row exists, so the refusal is written to the item —
    /// ``no_candidate_agent: phase `<p>` `` as a note and `open -> blocked` — and handed back for
    /// the caller to raise. One [`block_if_idle`](htui_core::store::WriteStore::block_if_idle)
    /// call (MOD-144 R1): it takes the item's lock before it reads the item's runs, so a live run
    /// another box created since `startable`'s lock-free read (`create_run` no longer writes the
    /// item) makes it write nothing (D98: the run holds the item), and the refusal is still
    /// raised here. An item another writer moved since (a close, a block) keeps its status and
    /// still gets the note: a refusal nobody can read is what invariant 7 forbids.
    ///
    /// MOD-43 M1 (P8): `picked` (a box from the picker) writes nothing; the refusal is still
    /// handed back.
    pub(super) async fn refuse_rung_four(
        &self,
        item: &Item,
        phase: String,
        picked: bool,
    ) -> Result<ResolveError, EngineError> {
        if !picked {
            let failure = RunFailure::NoCandidateAgent {
                phase: phase.clone(),
                detail: String::new(),
            };
            self.block_if_idle(item.id, failure.to_string()).await?;
        }
        Ok(ResolveError::NoCandidate { phase })
    }

    /// `R-ORCH-10` at `StartRun` (MOD-7 milestone 3, D79, D82): no run row exists, so the refusal
    /// is written to the item, `missing tags: a, b` as a note on this box and `open -> blocked`,
    /// and handed back. The write is [`Self::refuse_rung_four`]'s one `block_if_idle` call, with
    /// its rules: nothing over a live run another box created since `startable`'s read (D98), the
    /// note on an item another writer moved (invariant 7).
    ///
    /// MOD-43 M1 (P8): `picked` writes nothing, as [`Self::refuse_rung_four`].
    pub(super) async fn refuse_missing_tags(
        &self,
        item: &Item,
        missing: Vec<String>,
        picked: bool,
    ) -> Result<EngineError, EngineError> {
        if !picked {
            self.block_if_idle(item.id, missing_tags_failure(&missing))
                .await?;
        }
        Ok(EngineError::MissingTags {
            item: item.id,
            run: None,
            missing,
        })
    }

    /// MOD-130 M2 P11: the target cascade's levels for a run of `item` (filed on `project`)
    /// started from `workspace`, resolved by [`htui_core::model::resolve_target`]. An item filed
    /// on a scope row answers its project row as `workspace` and has no project level (D5); any
    /// other item's workspace level is the scope row of `workspace`, the level skipped when it is
    /// `None` (D6). Settings is `app_setting.default_target` (P5).
    ///
    /// # Errors
    /// `NotFound` for a scope row gone since `scope_project` read it, the store's own, and
    /// `default_target_in`'s for a malformed Settings value.
    pub(super) async fn cascade_target(
        &self,
        item: &Item,
        project: &Project,
        workspace: Option<WorkspaceId>,
        workflow: Option<htui_core::model::TargetId>,
    ) -> Result<htui_core::model::ResolvedTarget, EngineError> {
        // MOD-44 M3 P46: the one cascade, so the pre-enqueue filters never disagree with it.
        crate::target::resolve::cascade(
            self.parts.store,
            &self.parts.app,
            item,
            project,
            workspace,
            workflow,
        )
        .await
    }

    /// MOD-130 M2 P11: the project row `id`, `NotFound` when it is gone.
    pub(super) async fn project_row(&self, id: ProjectId) -> Result<Project, EngineError> {
        htui_core::store::WorkerStore::project(self.parts.store, id)
            .await?
            .ok_or_else(|| {
                StoreError::NotFound {
                    entity: "project",
                    id: id.to_string(),
                }
                .into()
            })
    }

    /// MOD-130 M2 P10 at `StartRun`: the target `level` chose cannot run here, and no run row
    /// exists, so the refusal's sentence and its level (R1 F1: ``…; chosen by its project``) are
    /// written to the item as a note and `open -> blocked`, and [`EngineError::TargetRefused`] is
    /// handed back. The write is [`Self::refuse_missing_tags`]'s one `block_if_idle` call, with
    /// its rules: nothing over a live run another box created since `startable`'s read (D98), the
    /// note on an item another writer moved (invariant 7).
    ///
    /// R1 L2: a [`Retired`](htui_core::model::TargetRefusal::Retired) refusal is soft: it writes
    /// no note and blocks nothing. Retiring refuses a target any level names, so only a race
    /// reaches it (a stale `app` map, or a retire between the reads), and the next tick re-reads
    /// the cascade. Every other refusal blocks.
    ///
    /// MOD-43 M1 (P8): `picked` writes nothing, as [`Self::refuse_rung_four`].
    pub(super) async fn refuse_target(
        &self,
        item: &Item,
        refusal: htui_core::model::TargetRefusal,
        level: htui_core::model::TargetSource,
        picked: bool,
    ) -> Result<EngineError, EngineError> {
        if !picked && !matches!(refusal, htui_core::model::TargetRefusal::Retired { .. }) {
            self.block_if_idle(
                item.id,
                crate::command::target_refusal_note(&refusal, level),
            )
            .await?;
        }
        Ok(EngineError::TargetRefused {
            item: item.id,
            refusal,
            level,
        })
    }

    /// §6.2's `approve` / `reject with note` / `accept artifact`.
    pub(super) async fn answer_gate(
        &self,
        run: RunId,
        step: StepId,
        answer: GateAnswer,
    ) -> Result<CommandOutcome, EngineError> {
        let run = self.run(run).await?;
        let snapshot = Self::snapshot_of(&run)?;
        let step = self.step(run.id, step).await?;
        // MOD-139 M2 D1: a part or a stage row is no node's, so no operator verb takes it.
        crate::command::operator_row(&step)?;
        let phase = Self::phase_at(run.id, &snapshot, step.position)?;
        let item = Self::item_of(&run)?;

        let has_output = self.output_of(item, &phase, step.id).await?.is_some();
        crate::command::answer_gate_enabled(&step, &phase, has_output, &answer)?;
        // MOD-139 M3 Confirm 3 (P-1, P-2): an approve or a skip would land an integrate parked on
        // a part its capture does not hold; the park's reason is the item note (boxed read).
        if step.role == StepRole::Integrate
            && matches!(answer, GateAnswer::Approved | GateAnswer::Skipped)
        {
            let notes = Box::pin(self.parts.store.notes(item)).await?;
            crate::command::unmerged_park(&step, gate::parked_unmerged(&notes, &step))?;
            // T3 repair 2: a settle that outranks the post-check (`missing_output`, a deadline, a
            // cap, a crashed session) parks without naming the part, so the post-check re-runs
            // over the step's recorded capture (a read; boxed, the stack rule).
            Box::pin(self.unmerged_answer(&run, &snapshot, &phase, &step)).await?;
        }
        self.answer_guarded(&run, &snapshot, &step, &phase, answer)
            .await
            .map(|rest| CommandOutcome::Answered { rest })
    }

    /// [`Self::answer_gate`] past its guard, over the rows the guard read: the lease, the answer,
    /// the unpark and the leased walk.
    pub(super) async fn answer_guarded(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        answer: GateAnswer,
    ) -> Result<Rest, EngineError> {
        // MOD-138 M2 D8: the pre-answer read. A reject declines only the `asks_you` stop of an
        // `ok` settle, whose stop note names this step; a failed settle parked at the node's own
        // gate is rejected as ever. Read before the lease, so a store error leaves none behind.
        // Boxed (the engine's stack rule).
        let declines = match &answer {
            GateAnswer::Rejected { .. } if declines_on_reject(snapshot, &phase.name) => {
                let item = Self::item_of(run)?;
                let notes = Box::pin(self.parts.store.notes(item)).await?;
                gate::stopped_to_ask(&notes, step)
            }
            _ => false,
        };

        // Plan D108: after the pure guard and before the first write, so a live lease elsewhere
        // refuses with the gate still unanswered (blueprint F-N).
        let until = self.take_lease(run.id).await?;

        let now = self.now();
        let (outcome, note, to) = match &answer {
            GateAnswer::Approved => (GateOutcome::Approved, None, StepStatus::Done),
            GateAnswer::Skipped => (GateOutcome::Skipped, None, StepStatus::Done),
            // MOD-138 M2 D8 (plan Q-B), blueprint A3: a human's reject of a node's `asks_you`
            // stop declines its edges: `skipped`, `done`, the note kept, and the work lands
            // below as for any done step. A `changes_requested` edge still wins (the loop).
            GateAnswer::Rejected { note } if declines => {
                (GateOutcome::Skipped, Some(note.clone()), StepStatus::Done)
            }
            GateAnswer::Rejected { note } => (
                GateOutcome::Rejected,
                Some(note.clone()),
                StepStatus::Failed,
            ),
        };
        self.leased_window(run.id, async {
            // Plan D133: `Ok(false)` is another command's answer landing between the guard and
            // this write. Unparking now would walk on whatever gate the run is parked at by then.
            if !self
                .parts
                .store
                .answer_gate(step.id, outcome, note.clone(), now)
                .await?
            {
                return Err(stale_step(
                    run.id,
                    step.id,
                    StepStatus::AwaitingApproval,
                    to,
                ));
            }

            // Both answers unpark the run first. For a rejection that is blueprint A-5's order
            // and it is not cosmetic: the escalation's `move_run(Running -> AwaitingApproval)`
            // (gate.rs `escalate`) needs the run `running`, so the unpark comes first.
            self.unpark(run, now).await?;
            Ok(())
        })
        .await?;
        // MOD-41 plan D12: on a `worker` box the TUI hands the tail back. The adopter finishes an
        // approval by the frontier reconcile (plan D97) and a rejection by D131's `settle_failed`.
        if self.parts.tails == Tails::HandBack {
            return self.hand_back(run.id).await;
        }

        // Blueprint F-M: everything after the unpark writes to a `running` run, so all of it —
        // the review loop or the reconcile, not only `run_to_rest` — runs under the heartbeat.
        let tail = async {
            // MOD-138 M3 A10 (F12): another answered step a crash left unmerged (its command
            // died between `answer_gate` and the unpark) lands first, each boxed (D10), before
            // either tail: a looping rejection walks on too, and the join it creates would
            // otherwise count as proof that member landed (A8). The first refusal parks the run
            // again, the answer's own tail left to the next resume. A linear run has no member.
            if let Some(rest) = Box::pin(self.land_other_frontiers(run, snapshot, step.id)).await? {
                return Ok(rest);
            }
            // The mapped outcome, not the human's verb: a declined `asks_you` reject is `done`.
            if outcome == GateOutcome::Rejected {
                return self.after_rejection(run, snapshot, step, phase, now).await;
            }
            // `answer_gate` moved the step `awaiting_approval -> done`
            // (`store/traits.rs:788-791`), so this is the human's half of plan D25's "after a step
            // reaches `done`". A refusal parks the run again, with the reason on the item.
            let step = self.step(run.id, step.id).await?;
            match self.reconcile_done_step(run, &step, &[]).await? {
                Some(rest) => Ok(rest),
                None => self.run_to_rest(run.id).await,
            }
        };
        self.walk_leased(run.id, until, tail).await
    }

    /// MOD-138 M3 A10 (blueprint §4.3): every [`recover::frontiers`] member of `run` but
    /// `answered`, in topological order, reconciled before the answer's tail runs: before the
    /// answered step lands, or before a rejection's end or loop (T4 repair 1). `Some(rest)` is
    /// the first refusal's park; the members after it wait for the next answer or recovery.
    pub(super) async fn land_other_frontiers(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        answered: StepId,
    ) -> Result<Option<Rest>, EngineError> {
        let steps = self.parts.store.run_steps(run.id).await?;
        for winner in recover::frontiers(snapshot, &steps) {
            if winner == answered {
                continue;
            }
            let Some(done) = steps.iter().find(|step| step.id == winner) else {
                continue;
            };
            let siblings = Self::siblings(&group_at(&steps, done.position, done.attempt), winner);
            if let Some(rest) = Box::pin(self.reconcile_done_step(run, done, &siblings)).await? {
                return Ok(Some(rest));
            }
        }
        Ok(None)
    }

    /// What a human's rejection means: the review loop when the phase can loop, the end of the run
    /// when it cannot (ANA-2 `:577-578`, blueprint A-8).
    ///
    /// MOD-138 M3 (blueprint §3.6 step 4, T3 repair 2): a drain can leave the run parked on two
    /// steps, and the answer to one is not a walk, so `settle_walk` never sees a rejection that
    /// ends the run here (`finish_run(failed)`, or a loop with no target). This tail owes its
    /// cut writes instead: every row still waiting is cancelled with a note naming the rejected
    /// node. A linear run has no such row and writes nothing.
    pub(super) async fn after_rejection(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        now: DateTime<Utc>,
    ) -> Result<Rest, EngineError> {
        match self.rejection(run, snapshot, step, phase, now).await? {
            Some(rest) => {
                if rest.run.is_terminal() {
                    let row = self.run(run.id).await?;
                    Box::pin(self.cancel_unsettled(&row, Some(step.position))).await?;
                }
                Ok(rest)
            }
            None => self.run_to_rest(run.id).await,
        }
    }

    /// [`Self::after_rejection`] up to the walk: `None` is the loop's `Resumed`, and the caller
    /// walks on. Plan D131 reaches it for a rejection a crash left unfinished, with the step
    /// already `failed`.
    ///
    /// MOD-138 M2 D7, blueprint A3: the node's edges decide, never its name. A
    /// `changes_requested` edge loops over it (the review loop); else a `fails` edge loops over
    /// it; else the run ends `rejected: <phase>` (ANA-2 `:577-578`, blueprint A-8). A human's
    /// reject reaches here from an `asks_you` node only when it also reads its verdict or when
    /// the park is a failed settle's at the node's own gate; the reject of any other `asks_you`
    /// stop declines its edges instead (D8, `answer_guarded`).
    pub(super) async fn rejection(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        now: DateTime<Utc>,
    ) -> Result<Option<Rest>, EngineError> {
        let edge = {
            let graph = crate::walk::Graph::of(snapshot);
            graph
                .loop_edge(&phase.name, EdgeKind::ChangesRequested)
                .or_else(|| graph.loop_edge(&phase.name, EdgeKind::Fails))
                .cloned()
        };
        let Some(edge) = edge else {
            self.end_run(
                run.id,
                RunStatus::Failed,
                Some(
                    &RunFailure::Rejected {
                        phase: phase.name.clone(),
                    }
                    .to_string(),
                ),
                now,
            )
            .await?;
            self.cleanup_walk(run.id).await?;
            return Ok(Some(Rest {
                run: RunStatus::Failed,
                position: Some(step.position),
                failure: Some(RunFailure::Rejected {
                    phase: phase.name.clone(),
                }),
            }));
        };
        Box::pin(self.loop_over(run.id, snapshot, step, &edge)).await
    }

    /// MOD-138 M2 D7: one turn of `gate::edge_loop` over `edge` out of `step`, under a re-read
    /// run, mapped as `gate::apply`'s landing maps it: `Resumed` is `None` and the caller walks on;
    /// `Escalated` rests parked with `gate::loop_failure`; `NoTarget` rests `failed`, and since the
    /// loop wrote that `finish_run` itself (`gate::edge_loop`'s `NoTarget` sites) the engine still
    /// owes its cleanup (plan D36).
    pub(super) async fn loop_over(
        &self,
        run: RunId,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        edge: &SnapshotEdge,
    ) -> Result<Option<Rest>, EngineError> {
        let run = self.run(run).await?;
        let ctx = self.gate_context(&run, snapshot);
        match gate::edge_loop(&ctx, step, edge).await? {
            LoopOutcome::Resumed { .. } => Ok(None),
            LoopOutcome::Escalated { attempts, .. } => Ok(Some(Rest {
                run: RunStatus::AwaitingApproval,
                position: Some(step.position),
                failure: Some(gate::loop_failure(edge, attempts)),
            })),
            LoopOutcome::NoTarget => {
                self.cleanup_walk(run.id).await?;
                Ok(Some(Rest {
                    run: RunStatus::Failed,
                    position: Some(step.position),
                    failure: Some(RunFailure::NoLoopTarget),
                }))
            }
        }
    }

    /// MOD-138 M2 D6 (plan Q-A), blueprint §2.2: the walk's `Decide` cursor. `winner` is `done`
    /// and its node's `if` edges are undecided, so every one is evaluated now, once, and the
    /// answer written to `run_step.branch` as `{"<to>": bool}` under the walk's lease. Every
    /// later reader, a restarted process or an offline view, reads the row and never decides
    /// again; `record_branch`'s `Ok(false)` (a replay, or the step moved) writes nothing and the
    /// walk re-derives from the rows either way.
    ///
    /// The facts (D3): the winner's changed paths over its recorded ranges (the ranges `diff`
    /// reads), by scope name, with the primary repo's name for a bare glob (blueprint F12); its
    /// `verify_outcome`; the item's `key_prefix` and `required_tags`. The isolator is asked only
    /// when some predicate needs paths (F13). A decision is never guessed: an isolator error
    /// writes no `branch` and parks the run (`park_on_resume`: the note ``branch undecided:
    /// `<node>`: changed paths unavailable: <err>``, run `running -> awaiting_approval`, the item
    /// unwritten). `Decide` is a resumable park, so `Unblock` resumes the run and this runs again.
    ///
    /// A predicate outside the closed set, or an `if` edge with none, is a snapshot no resolve
    /// wrote (W4 refuses both at save and at resolve), so it is [`EngineError::Snapshot`].
    pub(super) async fn decide(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        winner: &RunStep,
    ) -> Result<Option<Rest>, EngineError> {
        let phase = Self::phase_at(run.id, snapshot, winner.position)?;
        let mut edges = Vec::new();
        for edge in crate::walk::Graph::of(snapshot).if_edges(&phase.name) {
            let refused = |reason: String| EngineError::Snapshot {
                run: run.id,
                reason: format!(
                    "the `if` edge from `{}` to `{}` has no predicate of the closed set: {reason}",
                    edge.from, edge.to
                ),
            };
            let predicate = edge
                .predicate
                .as_ref()
                .ok_or_else(|| refused("it has none".to_owned()))?;
            let predicate =
                IfPredicate::parse(&predicate.0).map_err(|err| refused(err.to_string()))?;
            edges.push((edge.to.clone(), predicate));
        }
        let item = self.item(Self::item_of(run)?).await?;
        let mut facts = BranchFacts {
            verify: winner.verify_outcome,
            item_prefix: item.key_prefix.clone(),
            item_tags: item.required_tags.clone(),
            ..BranchFacts::default()
        };
        if edges.iter().any(|(_, predicate)| predicate.needs_paths()) {
            let repos = self.parts.store.repos(run.project_id).await?;
            let trees = self.parts.store.step_trees(winner.id).await?;
            let commits = self.parts.store.step_commits(winner.id).await?;
            let changed = match self
                .place_of(run)
                .await?
                .trees
                .changed_paths(&trees, &commits)
                .await
            {
                Ok(changed) => changed,
                Err(err) => {
                    let body = format!(
                        "branch undecided: `{}`: changed paths unavailable: {err}",
                        phase.name
                    );
                    return Box::pin(self.park_on_resume(run.clone(), item.id, body))
                        .await
                        .map(Some);
                }
            };
            // By scope name, as `Self::changed_paths` maps them: a path in a repo outside the
            // run's scope is dropped.
            let scoped = |id: &RepoId| {
                repos
                    .iter()
                    .find(|repo| repo.id == *id && run.repo_scope.contains(id))
            };
            facts.paths = changed
                .paths
                .into_iter()
                .filter_map(|(id, path)| scoped(&id).map(|repo| (repo.name.clone(), path)))
                .collect();
            facts.truncated = changed.truncated;
            facts.primary = run
                .repo_scope
                .iter()
                .filter_map(scoped)
                .find(|repo| repo.is_primary)
                .map(|repo| repo.name.clone());
        }
        let branch: serde_json::Map<String, Value> = edges
            .iter()
            .map(|(to, predicate)| (to.clone(), Value::Bool(predicate.evaluate(&facts))))
            .collect();
        self.parts
            .store
            .record_branch(
                StepFence::Lease(self.parts.owner),
                winner.id,
                &Value::Object(branch),
            )
            .await?;
        Ok(None)
    }

    /// MOD-138 M2 D7, blueprint §2.4: the walk's `Loop` cursor. `source` is `done` + `approved`
    /// and its back `asks_you` edge to `to` has budget, so one turn of `gate::edge_loop` runs
    /// over it ([`Self::loop_over`]): budget only (blueprint A5), then the region retired target
    /// first and source last (A6), so a crash part-way through replays the retirement. An edge
    /// the snapshot does not carry is a snapshot no walk wrote: [`EngineError::Snapshot`].
    pub(super) async fn loop_back(
        &self,
        run: RunId,
        snapshot: &GraphSnapshot,
        source: &RunStep,
        to: &str,
    ) -> Result<Option<Rest>, EngineError> {
        let phase = Self::phase_at(run, snapshot, source.position)?;
        let edge = crate::walk::Graph::of(snapshot)
            .back_asks_you(&phase.name)
            .find(|edge| edge.to == to)
            .cloned();
        let Some(edge) = edge else {
            return Err(EngineError::Snapshot {
                run,
                reason: format!(
                    "cursor `loop` names no back `asks_you` edge from `{}` to `{to}`",
                    phase.name
                ),
            });
        };
        Box::pin(self.loop_over(run, snapshot, source, &edge)).await
    }

    /// §6.2's `retry`: supersede the answered step (or leave the failed one) and admit the next
    /// attempt.
    pub(super) async fn retry_step(
        &self,
        run: RunId,
        step: StepId,
    ) -> Result<CommandOutcome, EngineError> {
        let run = self.run(run).await?;
        let snapshot = Self::snapshot_of(&run)?;
        let row = self.step(run.id, step).await?;
        // MOD-139 M2 D1: a part or a stage row is no node's, so no operator verb takes it.
        crate::command::operator_row(&row)?;
        let phase = Self::phase_at(run.id, &snapshot, row.position)?;
        let item = self.item(Self::item_of(&run)?).await?;
        let steps = self.parts.store.run_steps(run.id).await?;
        // Blueprint D184: the whole order — the run's status (a terminal run would gain an orphan
        // `pending` step, `docs/ANA-2.md:614`), the blocked item (F-J, R-4), the fan-out route
        // (plan D65) and `retry_enabled` — is `command::retry_admitted`, which the Runs tab's
        // greying read calls over the same rows.
        crate::command::retry_admitted(&run, item.status, &steps, &row, &phase)?;
        // Plan D65, blueprint F-D: any member of a fanned-out slot retries the whole group: every
        // member of the slot is retired (candidates and judge, plan D66's `retire_slot`), the run
        // unparks, and stage 1 admits the whole group at `attempt + 1`.
        if phase.fan_out > 1 {
            return self
                .retry_group_guarded(&run, &snapshot, &row, &phase, &steps)
                .await;
        }
        self.retry_guarded(&run, &snapshot, &row, &phase).await
    }

    /// [`Self::retry_step`] past its guards, over the rows they read: the lease, the answer, the
    /// unpark and the leased walk.
    pub(super) async fn retry_guarded(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        row: &RunStep,
        phase: &SnapshotPhase,
    ) -> Result<CommandOutcome, EngineError> {
        let until = self.take_lease(run.id).await?;

        let now = self.now();
        self.leased_window(run.id, async {
            match row.status {
                // `retried -> superseded` is `answer_gate`'s own arm (`store/traits.rs:786-791`).
                StepStatus::AwaitingApproval => {
                    // Plan D133: the step was answered between the guard and this write.
                    if !self
                        .parts
                        .store
                        .answer_gate(row.id, GateOutcome::Retried, None, now)
                        .await?
                    {
                        return Err(stale_step(
                            run.id,
                            row.id,
                            StepStatus::AwaitingApproval,
                            StepStatus::Superseded,
                        ));
                    }
                }
                // A `failed` step is left alone: `failed` reaches only `awaiting_approval` and
                // `cancelled` (`model/run.rs:126`), so superseding it is a `Constraint` (plan D5).
                StepStatus::Failed => {}
                _ => {
                    return Err(EngineError::NotGated {
                        step: row.id,
                        status: row.status,
                        expected: "awaiting_approval | failed",
                    });
                }
            }
            // Plan D133: for a `failed` step nothing above wrote, so the unpark is the first
            // compare-and-set, and a parked run that is no longer parked was moved by another
            // command.
            if !self.unpark(run, now).await? && run.status == RunStatus::AwaitingApproval {
                return Err(stale_run(
                    run.id,
                    RunStatus::AwaitingApproval,
                    RunStatus::Running,
                ));
            }
            Ok(())
        })
        .await?;
        // MOD-41 plan D12: the hand-back admits the next attempt in a window of its own, so the
        // adopter walks a `pending` row rather than reading D131's unfinished failure or
        // reconciling the previous winner again. Blueprint F-34: that window runs without the
        // heartbeat; `admit` is bounded (stage-1 reads and `create_step`s), and any error of it
        // gives the lease back (plan D149).
        if self.parts.tails == Tails::HandBack {
            let admitted = self
                .leased_window(run.id, async {
                    let run = self.run(run.id).await?;
                    let steps = self.parts.store.run_steps(run.id).await?;
                    let attempt = next_attempt(&steps, row.position);
                    self.admit(&run, snapshot, phase, attempt).await
                })
                .await?;
            let handed = self.hand_back(run.id).await?;
            return Ok(CommandOutcome::Retried {
                step: row.id,
                rest: admitted.unwrap_or(handed),
            });
        }

        // Admitted rather than created outright, so the next attempt passes through the capability
        // interlock like any other — a phase whose only candidate lost its inline-approval
        // capability since the last attempt must not be retried onto it.
        let tail = async {
            let run = self.run(run.id).await?;
            let steps = self.parts.store.run_steps(run.id).await?;
            let attempt = next_attempt(&steps, row.position);
            match self.admit(&run, snapshot, phase, attempt).await? {
                Some(rest) => Ok(rest),
                None => self.run_to_rest(run.id).await,
            }
        };
        let rest = self.walk_leased(run.id, until, tail).await?;
        Ok(CommandOutcome::Retried { step: row.id, rest })
    }

    /// [`Self::retry_step`]'s group route past its guards, over the `steps` they read: the lease, the slot's
    /// retirement, the unpark and the leased walk.
    pub(super) async fn retry_group_guarded(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        row: &RunStep,
        phase: &SnapshotPhase,
        steps: &[RunStep],
    ) -> Result<CommandOutcome, EngineError> {
        let attempt = row.attempt;
        let until = self.take_lease(run.id).await?;

        let now = self.now();
        self.leased_window(run.id, async {
            // Plan D133: a member moved between the guard and its retirement stops the retry,
            // and the lease is given back (plan D149, as for every error of the window).
            gate::retire_slot(&self.gate_context(run, snapshot), steps, row.position, now).await?;
            self.unpark(run, now).await?;
            Ok(())
        })
        .await?;
        // MOD-41 plan D12: as `retry_guarded`'s hand-back, the whole next group admitted.
        if self.parts.tails == Tails::HandBack {
            let admitted = self
                .leased_window(run.id, async {
                    let run = self.run(run.id).await?;
                    self.admit(&run, snapshot, phase, attempt + 1).await
                })
                .await?;
            let handed = self.hand_back(run.id).await?;
            return Ok(CommandOutcome::Retried {
                step: row.id,
                rest: admitted.unwrap_or(handed),
            });
        }

        let tail = async {
            let run = self.run(run.id).await?;
            match self.admit(&run, snapshot, phase, attempt + 1).await? {
                Some(rest) => Ok(rest),
                None => self.run_to_rest(run.id).await,
            }
        };
        let rest = self.walk_leased(run.id, until, tail).await?;
        Ok(CommandOutcome::Retried { step: row.id, rest })
    }

    /// §6.2's `select` (plan D65, criterion 10): a human's pick of a parked slot's winner.
    ///
    /// `select_fanout` settles the slot in one transaction — the winner `selected`, the losers
    /// superseded, a live judge `done` — and leaves a judge that already failed alone, with its
    /// reason (`store/traits.rs:808-813`). The reason is also an `item_note` (plan D77): with no
    /// judge, or a failed one, `select_fanout` has nowhere to write it. Then the run unparks, the
    /// winner is reconciled with its siblings, and the walk goes on.
    pub(super) async fn select_fanout(
        &self,
        run: RunId,
        position: i32,
        attempt: i32,
        winner: StepId,
    ) -> Result<CommandOutcome, EngineError> {
        let run = self.run(run).await?;
        let snapshot = Self::snapshot_of(&run)?;
        let phase = Self::phase_at(run.id, &snapshot, position)?;
        let steps = self.parts.store.run_steps(run.id).await?;
        let slot = group_at(&steps, position, attempt);
        crate::command::select_enabled(&run, &slot, winner, position, attempt)?;
        let siblings = Self::siblings(&slot, winner);
        let until = self.take_lease(run.id).await?;

        let now = self.now();
        let index = slot
            .iter()
            .find(|step| step.id == winner)
            .map_or(0, |step| step.fanout_index);
        self.leased_window(run.id, async {
            self.parts
                .store
                .select_fanout(
                    run.id,
                    position,
                    attempt,
                    winner,
                    Some(HUMAN_PICK_REASON.to_owned()),
                )
                .await?;
            self.note_selection(
                &run,
                winner,
                format!(
                    "fan-out `{}` attempt {attempt}: candidate {index} {HUMAN_PICK_REASON}",
                    phase.name
                ),
                now,
            )
            .await?;
            self.unpark(&run, now).await?;
            Ok(())
        })
        .await?;
        // MOD-41 plan D12: the adopter's frontier reconcile merges the same siblings
        // (`group_at(&steps, position, attempt)` minus the winner).
        if self.parts.tails == Tails::HandBack {
            return Ok(CommandOutcome::Selected {
                rest: self.hand_back(run.id).await?,
            });
        }

        let tail = async {
            let run = self.run(run.id).await?;
            let winner = self.step(run.id, winner).await?;
            match self.reconcile_done_step(&run, &winner, &siblings).await? {
                Some(rest) => Ok(rest),
                None => self.run_to_rest(run.id).await,
            }
        };
        let rest = self.walk_leased(run.id, until, tail).await?;
        Ok(CommandOutcome::Selected { rest })
    }

    /// Plan D77: the reason a winner was chosen, as an `item_note` naming the winner.
    pub(super) async fn note_selection(
        &self,
        run: &Run,
        winner: StepId,
        body: String,
        now: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        match run.item_id {
            Some(item) => self.note(item, body, Some(winner), now).await,
            None => Ok(()),
        }
    }

    /// The slot's candidates other than `winner`, for the isolator's reconcile (plan D54(d)).
    pub(super) fn siblings(slot: &[&RunStep], winner: StepId) -> Vec<StepId> {
        slot.iter()
            .map(|step| step.id)
            .filter(|id| *id != winner)
            .collect()
    }

    /// §4.8's `promote to chat` (MOD-4 plan D163, blueprint D191, D192).
    ///
    /// The guard ([`crate::command::promote_enabled`]) over the rows read, the lease, then in its
    /// window: a `running` step (reached only after the worker preempted its walk) moves to
    /// `awaiting_approval`, `promote_step` stamps `promoted_at` and parks the run in one
    /// transaction (MOD-144: no item write), and a note says so. The lease is given back — a parked
    /// run holds none (plan D87) — and the answer says how the chat opens ([`Self::opening`]). No
    /// `run(kind = 'chat')` row is written, and the step's `prompt_digest` and `trim_record` are
    /// never touched.
    pub(super) async fn promote(
        &self,
        run: RunId,
        step: StepId,
        chat_open: bool,
    ) -> Result<CommandOutcome, EngineError> {
        let run = self.run(run).await?;
        let snapshot = Self::snapshot_of(&run)?;
        let row = self.step(run.id, step).await?;
        // MOD-139 M2 D1: a part or a stage row is no node's, so no operator verb takes it.
        crate::command::operator_row(&row)?;
        let phase = Self::phase_at(run.id, &snapshot, row.position)?;
        let item = self.item(Self::item_of(&run)?).await?;
        // MOD-139 M3 Confirm 3 (P-3) and ruling R-1: no integrate row is promoted, since an
        // accepted promotion would land it before its post-check; a park on
        // `integrate_incomplete` says so in its own words (boxed read). Before `promote_enabled`,
        // which refuses every integrate row in the words the worker's views show (T3 repair 2).
        if row.role == StepRole::Integrate {
            let notes = Box::pin(self.parts.store.notes(item.id)).await?;
            crate::command::integrate_promotion(&row, gate::parked_unmerged(&notes, &row))?;
        }
        let steps = self.parts.store.run_steps(run.id).await?;
        crate::command::promote_enabled(&run, item.status, &steps, &row, &phase, chat_open)?;

        // Plan D108's order: after the pure guard and before the first write.
        self.take_lease(run.id).await?;
        let now = self.now();
        self.leased_window(run.id, async {
            if row.status == StepStatus::Running {
                self.move_step(
                    run.id,
                    row.id,
                    StepStatus::Running,
                    StepStatus::AwaitingApproval,
                    now,
                )
                .await?;
            }
            self.parts.store.promote_step(row.id, now).await?;
            self.note(
                item.id,
                format!(
                    "step {} (`{}` attempt {}) promoted to chat",
                    row.id, phase.name, row.attempt
                ),
                Some(row.id),
                now,
            )
            .await
        })
        .await?;
        // A parked run holds no lease (plan D87).
        self.release_lease(run.id).await;

        let rest = self.resting(&self.run(run.id).await?).await?;
        // The promotion is written by now: an opening that cannot be built is raised with the
        // step promoted, and the chat is simply not opened (the worker reports the sentence).
        let opening = self.opening(&run, &snapshot, &row, &phase, item.id).await?;
        Ok(CommandOutcome::Promoted {
            step: row.id,
            rest,
            opening: Box::new(opening),
        })
    }

    /// How a promoted step's chat opens (MOD-4 plan D163, blueprint D192, D193).
    ///
    /// The step's agent row decides with [`promote::opening_kind`]: its own session is resumed on
    /// either transport when the agent's caps say `resume` and the log has a `session_started`
    /// banner (MOD-37 M5); otherwise a fresh session opens with the `handoff` role's prompt, built
    /// from the phase's own spec ([`Self::phase_spec`]) with the step's summary, its diff so far
    /// and why it stopped. The handoff is built in both cases ([`Self::handoff_opening`]): a
    /// `Resume` carries it as the fallback a failed resume opens with, on a best-effort basis
    /// (MOD-37 review M-1): a handoff that cannot be built is logged and the resume goes ahead
    /// with no fallback, as it did before M5. A `Handoff` opening refuses. `cwd` is the step's
    /// primary tree, else its first; every other tree is an extra directory (ANA-2
    /// `:1208-1213`). Nothing here writes.
    pub(super) async fn opening(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        item: ItemId,
    ) -> Result<Opening, EngineError> {
        let candidate = Self::candidate_of(step, phase)?;
        let agent = self
            .parts
            .graphs
            .agent(candidate.agent_id)
            .await?
            .ok_or_else(|| EngineError::Snapshot {
                run: run.id,
                reason: format!(
                    "step {} names agent {}, which has no row",
                    step.id, candidate.agent_id
                ),
            })?;
        let events = self
            .parts
            .store
            .step_events(step.id)
            .await?
            .unwrap_or_default();
        let trees = self.parts.store.step_trees(step.id).await?;
        let repos = self.parts.store.repos(run.project_id).await?;
        // MOD-145 P15: a repo-less step chats in the session folder its walk recorded.
        let (cwd, extra_dirs) = chat_dirs(&trees, &repos)
            .or_else(|| {
                step.isolation_path
                    .as_ref()
                    .map(|path| (PathBuf::from(path), Vec::new()))
            })
            .ok_or_else(|| EngineError::Snapshot {
                run: run.id,
                reason: "the step has no tree to chat in".to_owned(),
            })?;

        let caps = htui_agent::registry::caps_for(&agent);
        // MOD-37 M5: the handoff is built for both openings. A `Resume` carries it as the fallback
        // the worker opens with when the resume fails. Boxed: this future sits in every dispatch
        // future (`every_case_name_dispatches`, H-9).
        let handoff = Box::pin(self.handoff_opening(
            run, snapshot, step, phase, item, &events, &trees, &repos, None,
        ))
        .await;
        let path = match promote::opening_kind(caps, &events) {
            // Review M-1: best effort. Whatever refused the handoff (a template, the assembler, a
            // store read) did not block a resume before M5, and does not now.
            OpeningKind::Resume(session_ref) => OpeningPath::Resume {
                session_ref,
                text: promote::RESUME_OPENING.to_owned(),
                fallback: handoff
                    .inspect_err(|err| {
                        tracing::warn!(
                            step = %step.id,
                            %err,
                            "the resume opens with no handoff fallback"
                        );
                    })
                    .ok()
                    .map(|(text, digest)| HandoffText { text, digest }),
            },
            OpeningKind::Handoff => {
                let (text, digest) = handoff?;
                OpeningPath::Handoff { text, digest }
            }
        };
        Ok(Opening {
            agent_id: agent.id,
            agent_name: agent.name,
            model: step.model.clone(),
            phase: step.phase_name.clone(),
            cwd,
            extra_dirs,
            path,
        })
    }

    /// §4.6(c)'s handoff text and digest for a promoted `step` (MOD-4 D193): what a `Handoff`
    /// opening sends, and what a `Resume` opening falls back to (MOD-37 M5). Nothing here writes.
    ///
    /// MOD-125 M3 D7: a resumed stopped step's fallback is this text too, with `reason`
    /// ([`promote::STOP_REASON`]); `None` reads the run's failure, else the gate's note.
    #[expect(
        clippy::too_many_arguments,
        reason = "the step's run, snapshot, row and phase, its item, and the three reads `opening` \
                  already made; re-reading them here would double the promotion's store round \
                  trips; and the stop's reason (MOD-125 M3 D7)"
    )]
    pub(super) async fn handoff_opening(
        &self,
        run: &Run,
        snapshot: &GraphSnapshot,
        step: &RunStep,
        phase: &SnapshotPhase,
        item: ItemId,
        events: &[SessionEvent],
        trees: &[RunStepTree],
        repos: &[Repo],
        reason: Option<String>,
    ) -> Result<(String, String), EngineError> {
        let spec = match self
            // MOD-139 M2 D13: a handoff opens a chat, no session beside a live sibling.
            .phase_spec(run, snapshot, step, phase, item, false, false)
            .await?
        {
            Ok(spec) => spec,
            // Not reachable with `strict = false`: a missing input is a note there.
            Err(StageThree::MissingInput(kind)) => {
                return Err(EngineError::Snapshot {
                    run: run.id,
                    reason: format!("the handoff prompt found no `{kind}` document"),
                });
            }
            // Not reachable with `strict = false` either: a handoff opens without a
            // persona it cannot find (MOD-26 OQ-5), and `phase_spec` never assembles.
            // Each carries its own sentence, never a `Debug` rendering (review N2).
            Err(StageThree::Refused(err)) => {
                return Err(EngineError::Snapshot {
                    run: run.id,
                    reason: format!("the handoff prompt was refused: {err}"),
                });
            }
            Err(StageThree::NoPersona(refusal)) => {
                return Err(EngineError::Snapshot {
                    run: run.id,
                    reason: format!("the handoff prompt was refused: {refusal}"),
                });
            }
        };
        let template = self
            .parts
            .graphs
            .prompt_template(run.project_id, HANDOFF_TEMPLATE, None)
            .await?
            .ok_or_else(|| ResolveError::NoTemplate {
                phase: phase.name.clone(),
                name: HANDOFF_TEMPLATE.to_owned(),
                project: run.project_id,
            })?;
        let roots: Vec<RepoRoot> = trees
            .iter()
            .map(|tree| RepoRoot {
                repo: repos
                    .iter()
                    .find(|repo| repo.id == tree.repo_id)
                    .map_or_else(|| tree.repo_id.to_string(), |repo| repo.name.clone()),
                root: PathBuf::from(&tree.path),
                source: RootSource::RunStepTree,
            })
            .collect();
        let commits = self.parts.store.step_commits(step.id).await?;
        // The diff is advisory (plan D55): a failed one opens the chat without it.
        let diff_so_far = match self.place_of(run).await?.trees.diff(trees, &commits).await {
            Ok(diff) => diff,
            Err(err) => {
                tracing::warn!(step = %step.id, %err, "the handoff opens without a diff");
                None
            }
        };
        // MOD-125 M3 D7: a resumed stopped step names its own reason (`run.failure` is NULL
        // while the run is stopped); a promotion reads the run's failure or the gate's note.
        let failure_reason = reason.unwrap_or_else(|| {
            run.failure
                .clone()
                .or_else(|| step.gate_note.clone())
                .unwrap_or_else(|| PROMOTED_AT_A_GATE.to_owned())
        });
        let spec =
            promote::handoff_spec(spec, &template, events, &roots, diff_so_far, failure_reason);
        let assembled = assemble(&spec, self.parts.scrubber)?;
        Ok((assembled.text, assembled.digest))
    }

    /// §4.8's `accept artifact` (MOD-4 plan D166, blueprint D194, `docs/ANA-2.md:1223-1233`).
    ///
    /// The guard ([`crate::command::accept_enabled`]), the lease, then the promoted step's stage
    /// 5 in the lease's window, under the heartbeat ([`Self::heartbeaten`], plan D86): the verify,
    /// as after a session that ended `EndTurn`; the capture and its commits; the settle columns.
    /// MOD-4 plan D211 (review H2): the verify's deadline is a fresh copy of the phase's, measured
    /// from the accept — a promoted step's `started_at` is its agent attempt's, often hours before
    /// the human accepts, and measured from it the verify would be `unavailable` without running.
    /// A `fail` verify refuses with [`EngineError::AcceptVerifyFailed`] — the outcome is recorded,
    /// a note says so, and the step stays promoted and parked. An `unavailable` one is not refused
    /// (plan D30: it never fails a step, and some of its causes are permanent); it is recorded and
    /// a note `accept: verify unavailable: <reason>` says the merge goes in unverified (D211).
    /// MOD-10 (blueprint A-11, amended A-1, `842a4ef0`): the walk's secrets are resolved after
    /// the guard and before the lease, unconditionally and on purpose. It is the accept's only
    /// way to re-mask the verify's output with them, and a refusal ([`EngineError::Secrets`],
    /// nothing written) refuses the accept while the promoted step can still be accepted again,
    /// instead of letting the walk the accept continues `fail_hard` at its next live step.
    /// Otherwise the `AnswerGate(Approved)` tail: the step `done` with `approved`, the unpark,
    /// the merge, and the walk from `position + 1`. On a node with an `asks_you` edge the tail is
    /// `AnswerGate(Skipped)`'s instead (MOD-138 M2 blueprint A2): the accept declines the edges.
    pub(super) async fn accept_artifact(
        &self,
        run: RunId,
        step: StepId,
        chat_live: bool,
    ) -> Result<CommandOutcome, EngineError> {
        let run = self.run(run).await?;
        let snapshot = Self::snapshot_of(&run)?;
        let row = self.step(run.id, step).await?;
        // MOD-139 M2 D1: a part or a stage row is no node's, so no operator verb takes it.
        crate::command::operator_row(&row)?;
        let phase = Self::phase_at(run.id, &snapshot, row.position)?;
        let item = Self::item_of(&run)?;
        let has_output = self.output_of(item, &phase, row.id).await?.is_some();
        let steps = self.parts.store.run_steps(run.id).await?;
        crate::command::accept_enabled(&steps, &row, &phase, has_output, chat_live)?;
        // MOD-10 (blueprint A-11, amended A-1): deliberate, whatever the phase. The verify below
        // re-masks its output with this walk's scrubber, which masks resolved values only once
        // they are resolved (a provider-less project reads nothing). And a refusal here refuses
        // the accept before the lease and the first write, so the step stays promoted and
        // parked and the human can accept again once the project's secrets resolve; resolving
        // later would let the walk the accept continues fail the run at its next live step.
        // Boxed (blueprint H-1).
        Box::pin(self.secrets_ready(&run))
            .await?
            .map_err(EngineError::Secrets)?;
        // MOD-117 M3 D9: the walk the accept continues needs the run's components; a refusal
        // here writes nothing, so the accept can be tried again.
        // R-D2: a passing failure (`Unavailable`) is this same refusal: retryable by design.
        if let Err(why) = Box::pin(self.components_ready(&run)).await? {
            return Err(EngineError::Components {
                run: run.id,
                reason: why.reason().to_owned(),
            });
        }

        // Plan D108's order: after the pure guard and before the first write.
        let until = self.take_lease(run.id).await?;
        let now = self.now();
        // Plan D86: the verify is unbounded when the phase has no deadline, so the window runs
        // under the heartbeat. A lease lost mid-verify drops the window before its capture and
        // settle writes, and the caller reads `LeaseLost`; any other `Err` of the window gives the
        // lease back (plan D149).
        let window = self.leased_window(run.id, async {
            let trees = self.parts.store.step_trees(row.id).await?;
            let repos = self.parts.store.repos(run.project_id).await?;
            let cwd = chat_dirs(&trees, &repos)
                .map(|(cwd, _)| cwd)
                .unwrap_or_default();
            // The chat's session ended as a session does: `EndTurn`. A verify runs only after a
            // `Done` (blueprint A-3), and this one's is the human's. MOD-4 plan D211: its deadline
            // is measured from the accept, not from the step's own start (review H2).
            let verify = self
                .verify(VerifyStage {
                    run: &run,
                    step: &row,
                    phase: &phase,
                    trees: &trees,
                    started_at: now,
                    session_cwd: &cwd,
                    result: &Ok(DoneEvent {
                        stop_reason: StopReason::EndTurn,
                    }),
                    // A human's chat runs under no timer (MOD-37 M4 D1 times walk sessions).
                    deadline_cut: false,
                })
                .await?;
            let after = self
                .place_of(&run)
                .await?
                .trees
                .capture(row.id, &trees)
                .await?;
            self.parts
                .store
                .record_commits(StepFence::Lease(self.parts.owner), row.id, &after)
                .await?;
            let verify_outcome = verify.as_ref().map(|report| report.outcome);
            let verify_exit_code = verify.as_ref().and_then(|report| report.exit_code);
            self.parts
                .store
                .finish_step(
                    StepFence::Lease(self.parts.owner),
                    row.id,
                    StepOutcome {
                        exit_code: None,
                        usage: None,
                        trim_record: None,
                        verify_outcome,
                        verify_exit_code,
                        finished_at: now,
                    },
                )
                .await?;
            // Blueprint D194: a failed verify is recorded and refused; the step stays promoted,
            // and the window gives the lease back.
            if verify_outcome == Some(VerifyOutcome::Fail) {
                let refusal = EngineError::AcceptVerifyFailed {
                    step: row.id,
                    exit_code: verify_exit_code,
                };
                self.note(
                    item,
                    format!("accept refused: {refusal}"),
                    Some(row.id),
                    now,
                )
                .await?;
                return Err(refusal);
            }
            // MOD-4 plan D211: `unavailable` is not refused, but a human reads that the merge
            // goes in unverified, and why. Only the reason: `ShellVerifier` writes it on the first
            // line and the command's captured tail after it, and that tail is already in
            // `command_run.output`.
            if let Some(report) = verify
                .as_ref()
                .filter(|report| report.outcome == VerifyOutcome::Unavailable)
            {
                let reason = report.output.lines().next().unwrap_or_default();
                self.note(
                    item,
                    format!("accept: verify unavailable: {reason}"),
                    Some(row.id),
                    now,
                )
                .await?;
            }
            Ok(())
        });
        self.heartbeaten(run.id, until, window).await??;

        // `AnswerGate(Approved)`'s tail: its lease take is a renewal of the one held here. Every
        // `Err` past that take already gave the lease back; one of the take itself (a store
        // error) did not, so the lease this command took is released here rather than left to
        // its TTL. The release is owner-guarded, so a second one, or one of a lease another
        // process holds, answers `Ok(false)`. A lost lease is never ours to give back (plan D128).
        // Blueprint A2 (plan Q-B over D8): on a node with an `asks_you` edge the accept declines
        // it, as a reject does: `skipped`, and the accepted work lands all the same.
        let answer = if gate::asks_you(&snapshot, &phase.name) {
            GateAnswer::Skipped
        } else {
            GateAnswer::Approved
        };
        match self
            .answer_guarded(&run, &snapshot, &row, &phase, answer)
            .await
        {
            Ok(rest) => Ok(CommandOutcome::Accepted { rest }),
            Err(err) => {
                if !matches!(err, EngineError::LeaseLost { .. }) {
                    self.release_lease(run.id).await;
                }
                Err(err)
            }
        }
    }

    /// §4.3 verdict 1's `unblock` (MOD-4 plan D161): one human action clears a held item.
    ///
    /// [`Self::unblock_case`] decides, then: [`UnblockCase::Reopen`] moves the item
    /// `blocked -> open`; [`UnblockCase::FollowRun`] moves it `blocked -> open` too, and its
    /// parked run's `awaiting_approval` is what reads *needs you*, so the run's gate verbs reach
    /// it (R-4, MOD-144); [`UnblockCase::Resume`]
    /// resumes the parked run through [`Self::resume`] under [`Tails::Walk`] (R-7), and on a
    /// worker box ([`Tails::HandBack`]) only unparks it through [`Self::hand_back_resume`] and
    /// hands it to the box's worker (MOD-41 plan D12); [`UnblockCase::RetryLanding`] puts the
    /// run's `refused` integration records back to `pending` ([`Self::retry_landing`], MOD-133 M2
    /// E6) and lands nothing itself: the caller, or the box's sweep, does. Each writes a note.
    pub(super) async fn unblock(&self, item: ItemId) -> Result<CommandOutcome, EngineError> {
        let case = self.unblock_case(item).await?;
        let now = self.now();
        let rest = match case {
            UnblockCase::Reopen => {
                if !self
                    .parts
                    .store
                    .transition(item, Status::Blocked, Status::Open)
                    .await?
                {
                    // Another writer moved the item after it was read, so it is no longer
                    // blocked: the refusal names where it is now, its latest graph run included.
                    let row = self.item(item).await?;
                    let runs = self.parts.store.runs(item).await?;
                    let latest = htui_core::model::latest_graph_run(&runs).map(|run| run.status);
                    return Err(EngineError::NotBlocked {
                        item,
                        state: htui_core::model::ItemState::of(row.status, latest),
                        why: crate::command::nothing_is_blocked(),
                    });
                }
                self.note(item, "unblocked: back to `open`".to_owned(), None, now)
                    .await?;
                None
            }
            UnblockCase::FollowRun(run) => {
                // MOD-144: the item goes back to `open`, and its parked run's
                // `awaiting_approval` is what reads *needs you*.
                if !self
                    .parts
                    .store
                    .transition(item, Status::Blocked, Status::Open)
                    .await?
                {
                    return Err(EngineError::StaleWrite {
                        run,
                        row: format!("item {item}"),
                        from: Status::Blocked.to_string(),
                        to: Status::Open.to_string(),
                    });
                }
                self.note(
                    item,
                    format!("unblocked: follows run {run}, parked at `awaiting_approval`"),
                    None,
                    now,
                )
                .await?;
                None
            }
            UnblockCase::Resume(run) => {
                self.note(item, format!("unblocked: resuming run {run}"), None, now)
                    .await?;
                Some(match self.parts.tails {
                    Tails::Walk => match self.resume(run).await? {
                        Resume::Walked(rest)
                        | Resume::TopologyChanged { rest, .. }
                        | Resume::SnapshotTampered { rest, .. } => rest,
                    },
                    Tails::HandBack => self.hand_back_resume(run).await?,
                })
            }
            UnblockCase::RetryLanding(run) => {
                self.retry_landing(item, run).await?;
                None
            }
        };
        Ok(CommandOutcome::Unblocked { item, case, rest })
    }

    /// MOD-133 M2 E6: [`UnblockCase::RetryLanding`]'s write. Every `refused` record of `run` goes
    /// back to `pending` in one compare-and-set (`WorkerStore::retry_landing`), and the item is
    /// noted with how many. None moved is a stale press (another press or process retried them
    /// first): [`EngineError::NotBlocked`] with [`crate::command::nothing_is_refused`], and no
    /// note.
    ///
    /// Public for the worker's `Unblock` task (MOD-133 M2 R1): once [`Self::unblock_case`] named
    /// the case, it retries exactly that run, so no second derivation can turn the press into a
    /// case that needs the run lock.
    pub async fn retry_landing(&self, item: ItemId, run: RunId) -> Result<(), EngineError> {
        let now = self.now();
        let moved = self.parts.store.retry_landing(run).await?;
        if moved == 0 {
            let row = self.item(item).await?;
            let runs = self.parts.store.runs(item).await?;
            let latest = htui_core::model::latest_graph_run(&runs).map(|run| run.status);
            return Err(EngineError::NotBlocked {
                item,
                state: htui_core::model::ItemState::of(row.status, latest),
                why: crate::command::nothing_is_refused(),
            });
        }
        let id = run.to_string();
        let short = &id[id.len().saturating_sub(8)..];
        self.note(
            item,
            format!("unblocked: retrying the landing of {moved} repo(s) of run {short}"),
            None,
            now,
        )
        .await
    }

    /// `R-TUI-9`'s close-out (MOD-4 plan D167, blueprint D208, ANA-2 §4.10).
    ///
    /// The reads [`Self::close_out_preview`] counts over, the guard
    /// ([`crate::command::close_out_enabled`]), then one `summary` document built by
    /// [`closeout::summary`] and written by `WorkerStore::close_out_accepted` with the item's move
    /// to `closed` as `resolution`, in one transaction that also re-stamps each citation in
    /// `reconfirm` at the version the person saw (MOD-135 M2 D2). No run lease is involved: the
    /// store re-checks a live run, the item's status, `Resolution::closes_from`, the landed work
    /// and each accepted citation inside that transaction (its S8 guard order), so a run started
    /// since, a landing moved since or a requirement amended since
    /// (`reconfirm_saw_another_version`) is refused there with nothing written. The commit rows
    /// already exist, so none are passed.
    ///
    /// MOD-135 M3 D6: with `follow_ups` accepted on the checklist, the same write goes through
    /// `DraftStore::close_out_with_follow_ups` instead, which also mints each draft as proposed
    /// (a fresh item id each, by this engine's user, from its box), marks it accepted and links
    /// the new item `origin` to this one; the store decides the drafts first (unknown, decided,
    /// another item's, kind deleted) and writes nothing on a refusal. With none, the write is
    /// `close_out_accepted`'s, as before. `ClosedOut` names the summary either way. The guard admits an open or blocked item; `default_for`
    /// reads the latest graph run (MOD-144); `resolution` is the one the Runs pane's picker sent.
    ///
    /// MOD-150 M2 D7: `names`, the key the person typed (`slug:KEY` accepted), is resolved in the
    /// item's project after the guard, and its id handed to the store, which decides whether the
    /// resolution records a link and refuses everything else (R-ENT-9). A key no item holds is
    /// `Store(NotFound { entity: "item", id: <key> })`, with nothing written. A name on a
    /// resolution that records no link is the store's `close_out_names_no_link`, answered before
    /// the lookup (review L5) and after the close-out law's `resolution_not_closable` and then
    /// MOD-135 S4's landed-work refusal (`close_out_landed_refusal` over the latest graph run's
    /// records), as the store orders them: law, landed, then the name. So an unknown key does not
    /// turn either refusal into `NotFound`.
    pub(super) async fn close_out(
        &self,
        item: ItemId,
        resolution: Resolution,
        names: Option<&str>,
        reconfirm: Vec<AcceptedReconfirm>,
        follow_ups: Vec<DraftId>,
    ) -> Result<CommandOutcome, EngineError> {
        let reads = self.close_out_reads(item).await?;
        let (_, finished) = crate::command::close_out_enabled(&reads.item, &reads.runs)?;
        if names.is_some() && !matches!(resolution, Resolution::Duplicate | Resolution::Superseded)
        {
            // D2's store order: the close-out law refuses first, then the name on a linkless
            // resolution (R1 verifier).
            if !resolution.closes_from(reads.item.status, finished) {
                let latest = htui_core::model::latest_graph_run(&reads.runs).map(|run| run.status);
                return Err(EngineError::Store(StoreError::Constraint(
                    htui_core::store::traits::resolution_not_closable(
                        item,
                        htui_core::model::ItemState::of(reads.item.status, latest),
                        resolution,
                    ),
                )));
            }
            // MOD-135 S4: then the landed-work law, before the name.
            if resolution.needs_landed_work()
                && let Some(latest) = htui_core::model::latest_graph_run(&reads.runs)
            {
                let records = self.parts.store.integrations(latest.id).await?;
                if let Some(why) = htui_core::store::traits::close_out_landed_refusal(
                    item,
                    resolution,
                    latest.id,
                    records.iter().map(|record| (record.repo_id, record.state)),
                ) {
                    return Err(EngineError::Store(StoreError::Constraint(why)));
                }
            }
            return Err(EngineError::Store(StoreError::Constraint(
                htui_core::store::traits::close_out_names_no_link(resolution),
            )));
        }
        let names = match names {
            None => None,
            Some(key) => Some(
                self.parts
                    .store
                    .item_by_key(reads.item.project_id, key)
                    .await?
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "item",
                        id: key.to_owned(),
                    })?,
            ),
        };
        // MOD-106, MOD-145 P17: names from every repo, archived ones included, and the folder trees.
        let repos = &reads.repos;
        // MOD-133 D11: every run's integration records, for the summary's section.
        let mut integrations = Vec::new();
        for run in &reads.summaries {
            integrations.extend(self.parts.store.integrations(run.id).await?);
        }
        let summary = closeout::summary(
            &reads.item,
            &reads.summaries,
            &reads.commits,
            &reads.folders,
            repos,
            DocumentId::new(),
            self.parts.user,
            self.now(),
            &integrations,
        );
        let accept = CloseOutAccept {
            resolution,
            names,
            reconfirm,
        };
        let written = if follow_ups.is_empty() {
            self.parts
                .store
                .close_out_accepted(item, &accept, summary, &[])
                .await?
        } else {
            // MOD-135 M3 D5, D6: minted by the person who closes, from this box; a repeated
            // draft collapses into one key of the map.
            let follow_ups = CloseOutFollowUps {
                accepted: follow_ups
                    .into_iter()
                    .map(|draft| (draft, ItemId::new()))
                    .collect(),
                decided_by: self.parts.user,
                box_id: Some(self.parts.box_id),
            };
            htui_core::store::DraftStore::close_out_with_follow_ups(
                self.parts.store,
                item,
                &accept,
                &follow_ups,
                summary,
                &[],
            )
            .await?
            .summary
        };
        Ok(CommandOutcome::ClosedOut {
            item,
            summary: written.id,
            version: written.version,
        })
    }

    /// §6.2's `cancel run` (plan D45, ANA-2 §12 criterion 13).
    ///
    /// Every step that has not settled moves to `cancelled` — `pending`, `running`,
    /// `awaiting_approval` and `failed` all reach it (`model/run.rs`) — then the run does, then
    /// plan D36's cleanup runs. `Ok(false)` from a step move is ignored for plan D17's reason:
    /// another process settling a step under this call is not this call's to report, and the run
    /// is ending either way.
    ///
    /// The position is read **before** the moves, because after them there is no live step left
    /// for `cursor` to name and a caller would be told `None` — "the run finished" — about a run
    /// that was stopped at position 2.
    ///
    /// `pub` for the same reason [`cleanup_run`](Self::cleanup_run) is: `htui`'s `run_worker`, on
    /// the Runs tab's behalf, is the caller ANA-2 §6.2 writes this row for. It preempts a live
    /// walk of the run before it cancels (MOD-4 plan D157).
    ///
    /// Since MOD-4 plan D179 (R-28) a `running` or parked run's lease is taken first, as every
    /// other command's is, and given back once the run is cancelled and cleaned up. Since MOD-41
    /// OQ-4 a `queued` run's cancel is a compare-and-set on `queued` (another process's worker may
    /// claim it at any time), which falls back to the leased path when the claim won.
    ///
    /// # Errors
    /// [`EngineError::RunStatus`] for a run that has already finished; [`EngineError::LeaseHeld`]
    /// for a live lease another process holds, with nothing written; the store's own refusals.
    pub async fn cancel_run(&self, run: RunId) -> Result<CommandOutcome, EngineError> {
        let row = self.run(run).await?;
        crate::command::cancel_enabled(&row)?;
        match row.status {
            RunStatus::Queued => self.cancel_from_queued(&row).await,
            RunStatus::Stopped => Box::pin(self.cancel_stopped(&row)).await,
            RunStatus::Waiting => Box::pin(self.cancel_waiting(&row)).await,
            _ => self.cancel_leased(&row).await,
        }
    }

    /// MOD-143 S12: [`Self::cancel_stopped`] of a run read `waiting`, over the store's
    /// [`cancel_waiting_run`](htui_core::store::WorkerStore::cancel_waiting_run): a waiting run
    /// holds no lease either, and its subgraph step is cancelled with the run. Its live child runs
    /// are cancelled once its own CAS has ([`Self::cancel_live_children`]).
    pub(super) async fn cancel_waiting(&self, row: &Run) -> Result<CommandOutcome, EngineError> {
        self.cancel_lease_less(row).await
    }

    /// MOD-143 S12: the cascade of a parent's end. Every live run of `child_runs(run)`: a `queued`
    /// one is cancelled at once (`queued -> cancelled`, a compare-and-set); any other, or a queued
    /// one a claim took first, gets a pending cancel row its driving box applies
    /// (`request_cancel`, idempotent on a pending one).
    pub(super) async fn cancel_live_children(&self, run: RunId) -> Result<(), EngineError> {
        for child in Box::pin(self.parts.store.child_runs(run)).await? {
            if !child.status.is_active() {
                continue;
            }
            if child.status == RunStatus::Queued
                && self
                    .parts
                    .store
                    .transition_run(
                        child.id,
                        RunStatus::Queued,
                        RunStatus::Cancelled,
                        self.now(),
                    )
                    .await?
            {
                continue;
            }
            self.parts
                .store
                .request_cancel(child.id, self.parts.user, child.driver())
                .await?;
        }
        Ok(())
    }

    /// MOD-125 M3 D6: [`Self::cancel_run`] of a run read `stopped`, by its executing box: with
    /// none, the store's CAS alone (`cancel_stopped_run(None)`: no tree is this box's); on this
    /// box, the CAS then plan D36's cleanup, lease-less, as [`Self::cancel_queued`]; on another
    /// box, [`EngineError::RunStatus`] with nothing written (that box's trees and sessions are
    /// its own). The CAS cancels every unsettled step, refuses the pending follow-ups and
    /// resolves a pending cancel row in one transaction (D2). A `false` CAS means a resume or
    /// another cancel won: the run is read again and takes the guard and the leased path, as
    /// [`Self::cancel_from_queued`] does.
    pub(super) async fn cancel_stopped(&self, row: &Run) -> Result<CommandOutcome, EngineError> {
        self.cancel_lease_less(row).await
    }

    /// [`Self::cancel_stopped`]'s and [`Self::cancel_waiting`]'s one body, over the store CAS of
    /// `row.status` (`stopped` or, MOD-143 S12, `waiting`). After a successful CAS, the run's
    /// live child runs are cancelled ([`Self::cancel_live_children`]; a stopped run with children
    /// was waiting at a subgraph node when its workspace stopped it); a refused CAS cascades
    /// nothing (R1 F6).
    pub(super) async fn cancel_lease_less(&self, row: &Run) -> Result<CommandOutcome, EngineError> {
        let parked = row.status;
        let position = self.resting(row).await?.position;
        let on_another_box = |run: RunId| EngineError::RunStatus {
            run,
            status: parked,
            expected: if parked == RunStatus::Waiting {
                "waiting on this box or on none"
            } else {
                "stopped on this box or on none"
            },
        };
        let on = match row.executing_box_id {
            None => None,
            Some(box_id) if box_id == self.parts.box_id => Some(box_id),
            Some(_) => return Err(on_another_box(row.id)),
        };
        let now = self.now();
        let cancelled = if parked == RunStatus::Waiting {
            self.parts.store.cancel_waiting_run(row.id, on, now).await?
        } else {
            self.parts.store.cancel_stopped_run(row.id, on, now).await?
        };
        if !cancelled {
            let row = self.run(row.id).await?;
            crate::command::cancel_enabled(&row)?;
            // Still parked so yet refused: its box moved under this call, and nothing was written.
            if row.status == parked {
                return Err(on_another_box(row.id));
            }
            return self.cancel_leased(&row).await;
        }
        Box::pin(self.cancel_live_children(row.id)).await?;
        if on.is_some() {
            self.cleanup_walk(row.id).await?;
        }
        Ok(CommandOutcome::Cancelled {
            rest: Rest {
                run: RunStatus::Cancelled,
                position,
                failure: None,
            },
        })
    }

    /// [`Self::cancel_run`] of a run read `queued` (OQ-4): the compare-and-set first. When a
    /// claim won between the read and it, the run is leased now: it is read again and takes the
    /// leased path, which refuses a live lease with `LeaseHeld`, writing nothing.
    pub(super) async fn cancel_from_queued(
        &self,
        row: &Run,
    ) -> Result<CommandOutcome, EngineError> {
        if let Some(outcome) = self.cancel_queued(row).await? {
            return Ok(outcome);
        }
        let row = self.run(row.id).await?;
        crate::command::cancel_enabled(&row)?;
        self.cancel_leased(&row).await
    }

    /// OQ-4, B-6: `queued → cancelled` as a compare-and-set, then plan D36's cleanup. The item is
    /// not written (MOD-144): its state is derived from its runs, and the cancelled run is
    /// skipped. `None` when the run left `queued` first: another process claimed it, and nothing
    /// is written. A `queued` run was never claimed, so it has no step and no lease to take.
    pub(super) async fn cancel_queued(
        &self,
        row: &Run,
    ) -> Result<Option<CommandOutcome>, EngineError> {
        let position = self.resting(row).await?.position;
        let now = self.now();
        if !self
            .parts
            .store
            .transition_run(row.id, RunStatus::Queued, RunStatus::Cancelled, now)
            .await?
        {
            return Ok(None);
        }
        self.cleanup_walk(row.id).await?;
        Ok(Some(CommandOutcome::Cancelled {
            rest: Rest {
                run: RunStatus::Cancelled,
                position,
                failure: None,
            },
        }))
    }

    /// [`Self::cancel_run`] of a `running` or parked run (MOD-4 plan D179, R-28): its lease is
    /// taken after the guard and before the first write, so a live stranger's lease refuses the
    /// cancel with nothing written (`LeaseHeld`). Then every unsettled step moves to `cancelled`,
    /// the run does, plan D36's cleanup runs, and the lease is given back.
    pub(super) async fn cancel_leased(&self, row: &Run) -> Result<CommandOutcome, EngineError> {
        let run = row.id;
        let position = self.resting(row).await?.position;
        self.take_lease(run).await?;
        let window = async {
            let now = self.now();
            let steps = self.parts.store.run_steps(run).await?;
            for step in &steps {
                if step.status.is_terminal() {
                    continue;
                }
                self.parts
                    .store
                    .transition_step(step.id, step.status, StepStatus::Cancelled, now)
                    .await?;
            }
            // `finish_run` ends the live run, which frees the item for a second run; `failure`
            // stays NULL because a cancel is a human's decision and not a failure.
            self.end_run(run, RunStatus::Cancelled, None, now).await?;
            self.cleanup_walk(run).await
        };
        self.leased_window(run, window).await?;
        // MOD-70 review M-3: under the lease still held, before it goes back.
        self.close_finished_follow_ups(run, FOLLOW_UP_RUN_CANCELLED)
            .await;
        self.release_lease(run).await;
        Ok(CommandOutcome::Cancelled {
            rest: Rest {
                run: RunStatus::Cancelled,
                position,
                failure: None,
            },
        })
    }

    /// MOD-125 M2 D3: settles `run` as `stopped` once this process's walk of it is quiesced —
    /// preempted and abandoned, ended on the run's cancel signal, or never live here (a sweep
    /// adoption before the walk began, a [`DeadWalks`] entry). `cancel_leased`'s shape minus
    /// everything terminal: no `finish_run`, no `cleanup_walk`, so the trees, the branch and the
    /// session banner stay and the item stays `in_progress` (M1 D2).
    ///
    /// 1. `Self::take_lease`: the preempted walk released the lease (`walk_leased`'s error arm,
    ///    or [`Self::abandoned`]); a take also drops a dead walk's entry and guards (plan D140,
    ///    D210). A run that is not `running`/parked, runs on another box, or whose lease a live
    ///    stranger holds answers `Ok(false)` with nothing written.
    /// 2. Under the lease: every follow-up window closes and a pending follow-up is refused with
    ///    [`FOLLOW_UP_SESSION_ENDED`] (D12; idempotent, best-effort), then the store's
    ///    [`stop_run`](htui_core::store::WorkerStore::stop_run): `running → stopped`, the running
    ///    steps `stopped`, the lease released in the same transaction.
    /// 3. `true`: the run's guards are released once more (touching no tree). `false` (it parked
    ///    meanwhile, or another writer settled it): the lease this call took goes back.
    ///
    /// The caller holds the run's lock (MOD-4 plan D157). Writes no activity row, as
    /// `cancel_leased` writes none; the runtime logs the stop with its mode.
    ///
    /// # Errors
    /// The store's own failures and an unknown run (`NotFound`); every "not this stop's to write"
    /// answer is `Ok(false)`.
    pub async fn settle_stop(&self, run: RunId) -> Result<bool, EngineError> {
        match self.take_lease(run).await {
            Ok(_) => {}
            Err(EngineError::RunStatus { .. } | EngineError::LeaseHeld { .. }) => return Ok(false),
            Err(err) => return Err(err),
        }
        let stopped = self
            .leased_window(run, async {
                self.close_finished_follow_ups(run, FOLLOW_UP_SESSION_ENDED)
                    .await;
                Ok(self.parts.store.stop_run(run, self.parts.owner).await?)
            })
            .await?;
        if stopped {
            self.release_guards(run, "releasing a stopped run's guards failed")
                .await;
        } else {
            self.release_lease(run).await;
        }
        Ok(stopped)
    }
}
