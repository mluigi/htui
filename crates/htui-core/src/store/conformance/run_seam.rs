//! ANA-2 section 8 run seam: runs, claims and leases.

use super::*;

// ------------------------------------------------------------------------------------------------
// ANA-2 §8: the run seam (MOD-4 milestone 1, plan D12)
// ------------------------------------------------------------------------------------------------

/// The caller's clock at `timestamptz`'s own resolution, which is what every §8 writer's stamp has
/// to be.
///
/// Blueprint F-S puts the clock in the caller's hands for `started_at`, `finished_at` and
/// `promoted_at`, and the cases below read those columns back and compare them with the value they
/// passed. `lease_expires_at` was in that list until MOD-40 plan D10 made it the store's clock
/// plus a TTL; [`assert_leased_for`] reads it. A raw [`Utc::now`] is nanoseconds on Linux;
/// Postgres keeps [`TIMESTAMPTZ_DIGITS`] of them and `MemStore` keeps all of them, so an
/// untruncated reading makes the two backends disagree about a column neither of them changed.
/// [`ChatRunSpec::mint`] has truncated for the same reason since MOD-2; this is the §8 writers'
/// half of it, and `PgStore` cannot fix it on its own — a store that truncated on the way in would
/// still hand back something the caller's own variable no longer equals.
pub(super) fn seam_clock() -> DateTime<Utc> {
    Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS)
}

/// The TTL the lease cases claim with: live for the whole case on any store (MOD-40 plan D10).
pub(super) const LEASE: TimeDelta = TimeDelta::minutes(5);

/// The smallest `R-ORCH-11` snapshot [`WriteStore::create_run`] accepts: the `htui` FEAT graph,
/// no phases, and the settings the seed rungs resolve to.
///
/// Deliberately not the fixture's own `demo_graph_snapshot`: a case that asserts the column
/// round-trips must pass a value it can recognise afterwards, and a snapshot with no phase is the
/// shortest one that still decodes as §5.1's type.
pub(super) fn run_snapshot() -> GraphSnapshot {
    GraphSnapshot {
        v: GraphSnapshot::V,
        graph: SnapshotGraph {
            id: ids::GRAPH_HTUI_FEAT,
            name: "feature".to_owned(),
            is_override: false,
            scope: None,
            revision: None,
        },
        topology: "sha256:conformance".to_owned(),
        mode: RunMode::Manual,
        phases: Vec::new(),
        settings: SnapshotSettings {
            default_isolation: Isolation::Worktree,
            per_token_cap_run: None,
            per_token_cap_batch: None,
            max_fan_out: 4,
            max_agents_per_run: 8,
            max_parallel_sessions: SnapshotSettings::DEFAULT_MAX_PARALLEL_SESSIONS,
            max_plan_revisions: SnapshotSettings::DEFAULT_MAX_PLAN_REVISIONS,
            max_child_runs: SnapshotSettings::DEFAULT_MAX_CHILD_RUNS,
            runtime_changes: crate::model::RuntimeChanges::Ask,
        },
        scope: None,
        personas: Vec::new(),
        memory: None,
        capture: None,
        source: None,
        edges: Vec::new(),
        integrate: std::collections::BTreeMap::new(),
        toolbox: None,
    }
}

/// A graph-run request with a fresh id, targeting the fixture box and started by the fixture user.
pub(super) fn new_run(project: ProjectId, item: ItemId, scope: Vec<RepoId>) -> NewRun {
    NewRun {
        id: RunId::new(),
        project_id: project,
        item_id: item,
        mode: RunMode::Manual,
        target_box_id: ids::BOX,
        executing_box_id: None,
        started_by: ids::USER,
        graph_snapshot: run_snapshot(),
        repo_scope: scope,
        queued_at: seam_clock(),
        batch_id: None,
        workspace_id: None,
        target: None,
        parent_run_id: None,
        parent_step_id: None,
    }
}

/// A step request with a fresh id at one `(position, attempt, fanout_index)` slot of `run`.
pub(super) fn new_run_step(
    run: RunId,
    position: i32,
    attempt: i32,
    fanout_index: i32,
) -> NewRunStep {
    NewRunStep {
        id: StepId::new(),
        run_id: run,
        position,
        attempt,
        fanout_index,
        phase_name: "implement".to_owned(),
        agent_id: Some(ids::AGENT_CLAUDE),
        model: Some("opus".to_owned()),
        role: StepRole::Step,
        parent_step_id: None,
        node_key: None,
    }
}

/// A document request with a fresh id; the version is the store's to allocate, never the caller's.
pub(super) fn new_document(item: ItemId, kind: &str, step: Option<StepId>) -> NewDocument {
    NewDocument {
        id: DocumentId::new(),
        item_id: item,
        kind: kind.to_owned(),
        title: format!("{kind} of {item}"),
        body: String::new(),
        produced_by_step_id: step,
        created_by: ids::USER,
        created_at: seam_clock(),
    }
}

/// A note request with a fresh id, on the fixture box and by the fixture user.
pub(super) fn new_note(item: ItemId, author: UserId, step: Option<StepId>) -> NewNote {
    NewNote {
        id: NoteId::new(),
        item_id: item,
        body: "Refused: the tree was dirty.".to_owned(),
        created_by: author,
        box_id: Some(ids::BOX),
        via_step_id: step,
        created_at: seam_clock(),
    }
}

/// Creates `spec` and drives it `pending -> running -> awaiting_approval`, the two legal moves a
/// gate answer needs to have something to answer.
pub(super) async fn gated_step<S: WriteStore>(case: &str, store: &S, spec: NewRunStep) -> StepId {
    let id = spec.id;
    let at = seam_clock();
    store.create_step(spec).await.expect(case);
    for (from, to) in [
        (StepStatus::Pending, StepStatus::Running),
        (StepStatus::Running, StepStatus::AwaitingApproval),
    ] {
        assert!(
            store.transition_step(id, from, to, at).await.expect(case),
            "{case}: {from} -> {to} is a sanctioned move"
        );
    }
    id
}

/// MOD-125 M3: creates `spec` and drives it `pending -> running -> stopped`, a step a stop
/// interrupted. Only the step moves: its run's status is the case's own.
pub(super) async fn stopped_step<S: WriteStore>(
    case: &str,
    store: &S,
    spec: NewRunStep,
    at: DateTime<Utc>,
) -> StepId {
    let id = spec.id;
    store.create_step(spec).await.expect(case);
    for (from, to) in [
        (StepStatus::Pending, StepStatus::Running),
        (StepStatus::Running, StepStatus::Stopped),
    ] {
        assert!(
            store.transition_step(id, from, to, at).await.expect(case),
            "{case}: {from} -> {to} is a sanctioned move"
        );
    }
    id
}

/// The one step of `run` with that id, or a panic naming the case: the cases read steps back
/// through [`ReadStore::run_steps`], never through a store-specific accessor.
pub(super) async fn step_row<S: ReadStore>(
    case: &str,
    store: &S,
    run: RunId,
    step: StepId,
) -> RunStep {
    store
        .run_steps(run)
        .await
        .expect(case)
        .into_iter()
        .find(|row| row.id == step)
        .unwrap_or_else(|| panic!("{case}: run {run} holds step {step}"))
}

/// The run row, or a panic naming the case.
pub(super) async fn run_row<S: ReadStore>(case: &str, store: &S, run: RunId) -> Run {
    store
        .run(run)
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: run {run} exists"))
}

/// MOD-40 blueprint B29: `run`'s lease was written for `ttl` by the write that last stamped the
/// row. A lease is the store's clock plus a TTL (plan D10), and a generic case cannot read that
/// clock, so the expiry is read against the row's own `updated_at`, which the same write stamped
/// on the same clock: `MemStore` stamps both from one read (the span is exactly `ttl`); Postgres
/// stamps `updated_at` in its `BEFORE UPDATE` trigger, a few µs after the `SET` read
/// `clock_timestamp()` (the span is `ttl` less that gap). A released lease is `ttl = 0`.
///
/// Holds only while the lease write is the row's last write; read the row right after it.
///
/// # Panics
/// When the run holds no lease or the span is outside `(ttl - 1 s, ttl]`.
pub fn assert_leased_for(case: &str, run: &Run, ttl: TimeDelta, what: &str) {
    let Some(expiry) = run.lease_expires_at else {
        panic!("{case}: {what}: the run holds no lease");
    };
    let span = expiry - run.updated_at;
    assert!(
        span <= ttl && span > ttl - TimeDelta::seconds(1),
        "{case}: {what}: the lease runs {span} past the write that stamped it, not {ttl}"
    );
}

/// MOD-144: the item's derived display state, read the way a client reads it: the stored status
/// over the latest non-cancelled graph run of `runs(item)`.
pub(super) async fn state_of<S: ReadStore>(case: &str, store: &S, item: ItemId) -> ItemState {
    let row = item_row(case, store, item).await;
    let runs = store
        .runs(item)
        .await
        .unwrap_or_else(|error| panic!("{case}: runs of {item} must read: {error}"));
    ItemState::of(row.status, latest_graph_run(&runs).map(|run| run.status))
}

/// MOD-144: `startable`'s refusal sentence for `item` at `state`, the one `create_run` answers
/// (it names the item by its key).
pub(super) async fn not_startable<S: ReadStore>(
    case: &str,
    store: &S,
    item: ItemId,
    state: ItemState,
) -> String {
    crate::store::not_startable(item_row(case, store, item).await.key, state)
}

/// The item row, or a panic naming the case.
pub(super) async fn item_row<S: ReadStore>(case: &str, store: &S, item: ItemId) -> Item {
    store
        .item(item)
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: item {item} exists"))
}

/// MOD-125 D3 (blueprint F14): `create_run` records `run.workspace_id`, the workspace a graph run
/// was started from; `None` stays `None`; an unknown workspace is a foreign-key refusal that writes
/// no row and leaves the item where it was.
pub(super) async fn create_run_records_its_workspace<S: WriteStore>(store: &S) {
    const CASE: &str = "create_run_records_its_workspace";
    assert_eq!(
        item_row(CASE, store, ids::HTUI_ANA_2).await.status,
        Status::Open,
        "{CASE}: fixture precondition"
    );

    let mut unknown = new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new());
    unknown.workspace_id = Some(WorkspaceId::new());
    let refused = store.create_run(unknown.clone()).await;
    assert!(
        matches!(refused, Err(StoreError::Constraint(_))),
        "{CASE}: an unknown workspace is a foreign-key refusal, got {refused:?}"
    );
    assert!(
        store.run(unknown.id).await.expect(CASE).is_none(),
        "{CASE}: the refusal wrote no run row"
    );
    assert_eq!(
        item_row(CASE, store, ids::HTUI_ANA_2).await.status,
        Status::Open,
        "{CASE}: the refusal left the item open"
    );

    let mut scoped = new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new());
    scoped.workspace_id = Some(ids::WORKSPACE_PLATFORM);
    let created = store.create_run(scoped.clone()).await.expect(CASE);
    assert_eq!(
        created.workspace_id,
        Some(ids::WORKSPACE_PLATFORM),
        "{CASE}: the returned row carries the workspace"
    );
    assert_eq!(
        run_row(CASE, store, scoped.id).await.workspace_id,
        Some(ids::WORKSPACE_PLATFORM),
        "{CASE}: `run` reads the workspace back"
    );

    let unscoped = new_run(ids::PROJECT_HTUI, ids::HTUI_CLEAN_1, Vec::new());
    let created = store.create_run(unscoped.clone()).await.expect(CASE);
    assert_eq!(created.workspace_id, None, "{CASE}: `None` stays `None`");
    assert_eq!(
        run_row(CASE, store, unscoped.id).await.workspace_id,
        None,
        "{CASE}: `run` reads `None` back"
    );
}

/// Plan D6, MOD-144: the `run` row lands and the item row is not written (it reads `queued` from
/// the run); a refusal writes no run (ANA-2 §4.3, §5.1, ANA-35 §7.1). The `MemStore` twin is
/// `mem.rs::create_run_writes_only_the_run_and_nothing_when_the_law_refuses`; on Postgres the
/// snapshot column's own guard is `pg_criteria.rs::ck_run_graph_snapshot_is_not_valid_for_old_rows_and_checked_for_new`.
pub(super) async fn run_create_moves_the_item<S: WriteStore>(store: &S) {
    const CASE: &str = "run_create_moves_the_item";
    let before = item_row(CASE, store, ids::HTUI_ANA_2).await;
    assert_eq!(before.status, Status::Open, "{CASE}: fixture precondition");

    let request = new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new());
    let id = request.id;
    let scope = request.repo_scope.clone();
    let created = store.create_run(request).await.expect(CASE);
    assert_eq!(
        created.status,
        RunStatus::Queued,
        "{CASE}: a run starts queued"
    );
    assert_eq!(
        created.kind,
        RunKind::Graph,
        "{CASE}: create_run mints graph runs"
    );
    assert_eq!(
        created.item_id,
        Some(ids::HTUI_ANA_2),
        "{CASE}: the item is carried"
    );
    assert_eq!(
        created.executing_box_id, None,
        "{CASE}: nothing has claimed it"
    );
    assert_eq!(
        created.repo_scope, scope,
        "{CASE}: the request's scope is stored"
    );
    assert_eq!(
        (created.lease_box_id, created.lease_expires_at),
        (None, None),
        "{CASE}: an unclaimed run holds no lease"
    );
    let snapshot: GraphSnapshot = serde_json::from_value(
        created
            .graph_snapshot
            .clone()
            .unwrap_or_else(|| panic!("{CASE}: a graph run carries its snapshot")),
    )
    .unwrap_or_else(|error| panic!("{CASE}: the snapshot decodes as §5.1's type, got {error}"));
    assert_eq!(
        snapshot,
        run_snapshot(),
        "{CASE}: the snapshot round-trips whole"
    );

    let after = item_row(CASE, store, ids::HTUI_ANA_2).await;
    assert_eq!(
        after, before,
        "{CASE}: MOD-144: create_run writes nothing to the item, updated_at included"
    );
    assert_eq!(
        state_of(CASE, store, ids::HTUI_ANA_2).await,
        ItemState::Queued,
        "{CASE}: the item reads `queued` from its run"
    );
    assert_eq!(
        run_row(CASE, store, id).await,
        created,
        "{CASE}: `run` answers the row `create_run` returned"
    );

    let duplicate = NewRun {
        id,
        ..new_run(ids::PROJECT_AGY, ids::AGY_FEAT_1, Vec::new())
    };
    let repeated = store.create_run(duplicate).await;
    assert!(
        matches!(repeated, Err(StoreError::Constraint(_))),
        "{CASE}: a run id that exists is Constraint, got {repeated:?}"
    );

    let unknown = store
        .create_run(new_run(ids::PROJECT_HTUI, ItemId::new(), Vec::new()))
        .await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "item", .. })),
        "{CASE}: an unknown item is NotFound, got {unknown:?}"
    );

    // Plan D14 on a request with two faults at once: the item is looked up first, so the missing
    // row is what the refusal names even though the project is a foreign key that would also
    // refuse. Without this leg each store may order its own checks and still pass.
    let both_wrong = store
        .create_run(new_run(ProjectId::new(), ItemId::new(), Vec::new()))
        .await;
    assert!(
        matches!(both_wrong, Err(StoreError::NotFound { entity: "item", .. })),
        "{CASE}: D14 — an unknown item outranks an unknown project, got {both_wrong:?}"
    );

    // `run.repo_scope` is a `UUID[]`, and an array element cannot carry a `REFERENCES` clause, so
    // Postgres cannot refuse this one for us: the writer has to. A run scoped to a repo that does
    // not exist would make `claim_run`'s `repo_scope && $2::uuid[]` overlap test compare against a
    // phantom id for the rest of the run's life.
    let phantom = RepoId::new();
    let unscoped = store
        .create_run(new_run(ids::PROJECT_AGY, ids::AGY_FEAT_1, vec![phantom]))
        .await;
    assert!(
        matches!(unscoped, Err(StoreError::Constraint(ref message))
            if message.contains("run.repo_scope")),
        "{CASE}: a scope naming an unknown repo is refused by name, got {unscoped:?}"
    );
    assert_eq!(
        item_row(CASE, store, ids::AGY_FEAT_1).await.status,
        Status::Open,
        "{CASE}: and the refusal left the item where it was"
    );

    // `run.project_id` and `item.project_id` are two columns, and nothing in the schema ties them:
    // a run can be filed under project A while its item lives in project B, where `runs(item)`
    // would list it and `delete_project`'s count — which counts by `run.project_id` — would take
    // it with the wrong project. Both stores already hold the item row under lock here, so both
    // can compare.
    let elsewhere = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::AGY_FEAT_1, Vec::new()))
        .await;
    assert!(
        matches!(elsewhere, Err(StoreError::Constraint(ref message))
            if message.contains("is not in project")),
        "{CASE}: a run cannot be filed under a project its item is not in, got {elsewhere:?}"
    );
    assert_eq!(
        item_row(CASE, store, ids::AGY_FEAT_1).await.status,
        Status::Open,
        "{CASE}: and that refusal left the item where it was too"
    );

    // FEAT-1's rework run RUN_4 is live: startable refuses naming the derived state.
    let live = new_run(ids::PROJECT_HTUI, ids::HTUI_FEAT_1, Vec::new());
    let live_id = live.id;
    let refused = store.create_run(live).await;
    let expected = not_startable(CASE, store, ids::HTUI_FEAT_1, ItemState::Running).await;
    assert!(
        matches!(&refused, Err(StoreError::Constraint(sentence)) if *sentence == expected),
        "{CASE}: a live graph run refuses a second (MOD-144 Δ8), got {refused:?}"
    );
    assert_eq!(
        store.run(live_id).await.expect(CASE),
        None,
        "{CASE}: the refusal wrote no run row — create_run is one transaction"
    );

    let retry = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_CLEAN_1, Vec::new()))
        .await
        .expect(CASE);
    assert_eq!(
        retry.status,
        RunStatus::Queued,
        "{CASE}: an item whose latest run failed may be re-run"
    );
    assert_eq!(
        item_row(CASE, store, ids::HTUI_CLEAN_1).await.status,
        Status::Open,
        "{CASE}: the retry leaves the item row `open`"
    );
    assert_eq!(
        state_of(CASE, store, ids::HTUI_CLEAN_1).await,
        ItemState::Queued,
        "{CASE}: and it reads `queued` from the new run"
    );
}

/// ANA-2 §4.7's admission: the repo-scope overlap refuses before the slot count does, and the slot
/// count is the box rung of [`DEFAULT_MAX_CONCURRENT_ITEMS`].
///
/// The `MemStore` twin is `mem.rs::claim_run_refuses_an_overlapping_scope_and_a_full_box`; the
/// thing only Postgres can show — that two concurrent claims on the last slot cannot both win — is
/// `pg_criteria.rs::admission_is_serialised_by_the_box_row_lock`.
pub(super) async fn claim_run_admits_one_and_refuses_the_second<S: WriteStore>(store: &S) {
    const CASE: &str = "claim_run_admits_one_and_refuses_the_second";
    let repo = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", true))
        .await
        .expect(CASE)
        .id;
    let third_item = store
        .mint_item(new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "Third"))
        .await
        .expect(CASE)
        .id;
    let fourth_item = store
        .mint_item(new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "Fourth"))
        .await
        .expect(CASE)
        .id;

    let mut queued = Vec::new();
    for (item, scope) in [
        (ids::HTUI_ANA_2, vec![repo]),
        (ids::HTUI_CLEAN_1, vec![repo]),
        (third_item, Vec::new()),
        (fourth_item, Vec::new()),
    ] {
        queued.push((
            item,
            store
                .create_run(new_run(ids::PROJECT_HTUI, item, scope))
                .await
                .expect(CASE)
                .id,
        ));
    }
    let [(_, first), (second_item, second), (_, third), (_, fourth)] = queued[..] else {
        panic!("{CASE}: four runs were queued")
    };

    let owner = Uuid::now_v7();
    let at = seam_clock();

    assert_eq!(
        store
            .claim_run(first, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the first run is admitted"
    );
    let claimed = run_row(CASE, store, first).await;
    assert_eq!(
        claimed.status,
        RunStatus::Running,
        "{CASE}: the run started"
    );
    assert_eq!(
        claimed.executing_box_id,
        Some(ids::BOX),
        "{CASE}: the claiming box is recorded"
    );
    assert_eq!(
        claimed.started_at,
        Some(at),
        "{CASE}: `at` is the caller's clock"
    );
    assert_eq!(
        claimed.lease_box_id,
        Some(ids::BOX),
        "{CASE}: the lease names the box"
    );
    assert_leased_for(
        CASE,
        &claimed,
        LEASE,
        "the lease runs its TTL from the store's clock",
    );
    assert_eq!(
        state_of(CASE, store, ids::HTUI_ANA_2).await,
        ItemState::Running,
        "{CASE}: the item reads `running` from the claimed run (MOD-144: not written)"
    );

    assert_eq!(
        store
            .claim_run(second, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Overlaps {
            with: first,
            rule: OverlapRule::NotIsolated
        },
        "{CASE}: an overlapping repo_scope is refused while a slot is still free"
    );
    assert_eq!(
        run_row(CASE, store, second).await.status,
        RunStatus::Queued,
        "{CASE}: a refused claim writes nothing to the run"
    );
    assert_eq!(
        state_of(CASE, store, second_item).await,
        ItemState::Queued,
        "{CASE}: nor to its item"
    );

    assert_eq!(
        store
            .claim_run(third, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: an empty scope overlaps nothing (hazard H-10)"
    );
    assert_eq!(
        DEFAULT_MAX_CONCURRENT_ITEMS, 2,
        "{CASE}: the next leg reads as it does because the default is two"
    );
    assert_eq!(
        store
            .claim_run(fourth, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::SlotFull {
            running: 2,
            limit: 2
        },
        "{CASE}: the box is full at DEFAULT_MAX_CONCURRENT_ITEMS running runs"
    );
    // §4.7 draws the two predicates over two different sets, and `awaiting_approval` is where they
    // part: the slot count is `status = 'running'` alone, because "an `awaiting_approval` run
    // consumes no compute and must not hold a slot", while the overlap predicate "ranges over
    // non-terminal runs, including `awaiting_approval` ones, because a parked run still owns its
    // trees and its unmerged branch" (`docs/ANA-2.md` §4.7, invariant 6).
    assert!(
        store
            .transition_run(first, RunStatus::Running, RunStatus::AwaitingApproval, at)
            .await
            .expect(CASE),
        "{CASE}: the first run parks at a gate"
    );
    assert_eq!(
        store
            .claim_run(second, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Overlaps {
            with: first,
            rule: OverlapRule::NotIsolated
        },
        "{CASE}: a parked run still holds the trees of its repo_scope"
    );
    assert_eq!(
        store
            .claim_run(fourth, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: but it holds no slot, so the box that was full has one free"
    );

    assert_eq!(
        store
            .claim_run(first, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::NotClaimable,
        "{CASE}: a run that is no longer queued is not claimable"
    );

    let no_box = store
        .claim_run(second, BoxId::new(), owner, at, LEASE)
        .await;
    assert!(
        matches!(no_box, Err(StoreError::NotFound { entity: "box", .. })),
        "{CASE}: an unknown box is NotFound, got {no_box:?}"
    );
    let no_run = store
        .claim_run(RunId::new(), BoxId::new(), owner, at, LEASE)
        .await;
    assert!(
        matches!(no_run, Err(StoreError::NotFound { entity: "run", .. })),
        "{CASE}: the run is looked up before the box, got {no_run:?}"
    );
}

/// ANA-2 §4.7's rules L, I and P, as both stores decide them inside `claim_run` (plan D80, D83):
/// the verdict names the first overlapping live run in `(queued_at, id)` order and the rule that
/// fired, and a refusal writes nothing.
///
/// Criterion 15's parallel half is legs A and B (two isolated runs on disjoint paths of one repo
/// both run). Criterion 16's two halves are C–F and G–H: a **parked** run still refuses an
/// overlapping scope, and holds no slot, so two runs on another repo still fit beside it. The
/// two admitted runs are parked before the overlap legs because the fixture box has two slots
/// and `SlotFull` is decided before `Overlaps` (blueprint F-E); leg J pins that order, since it
/// both overlaps G and meets a full box. Every run gets its own `queued_at`, and B's is set before
/// A's although B's `RunId` is minted after, so "the first" in legs D–F rests on `queued_at` and
/// not on `RunId` order.
pub(super) async fn claim_run_applies_the_isolation_and_path_rules<S: WriteStore>(store: &S) {
    const CASE: &str = "claim_run_applies_the_isolation_and_path_rules";
    let core = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", true))
        .await
        .expect(CASE)
        .id;
    let web = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "web", false))
        .await
        .expect(CASE)
        .id;

    let isolated = |prefixes: &[&str]| RepoScope {
        isolated: true,
        local: false,
        prefixes: prefixes.iter().map(|prefix| (*prefix).to_owned()).collect(),
    };
    let legs: [(char, Vec<(RepoId, RepoScope)>); 10] = [
        ('A', vec![(core, isolated(&["src/"]))]),
        ('B', vec![(core, isolated(&["docs/"]))]),
        ('C', vec![(core, isolated(&["src/lib/"]))]),
        ('D', vec![(core, RepoScope::default())]),
        (
            'E',
            vec![(
                core,
                RepoScope {
                    local: true,
                    ..RepoScope::default()
                },
            )],
        ),
        ('F', vec![(core, isolated(&[]))]),
        ('G', vec![(web, isolated(&["src/"]))]),
        ('H', vec![(web, isolated(&["docs/"]))]),
        ('I', Vec::new()),
        ('J', vec![(web, isolated(&["src/"]))]),
    ];

    let at = seam_clock();
    let mut runs = Vec::new();
    for (offset, (leg, repos)) in (0_i64..).zip(legs) {
        let item = store
            .mint_item(new_item(
                ids::PROJECT_HTUI,
                ids::KIND_HTUI_FEAT,
                &format!("Leg {leg}"),
            ))
            .await
            .expect(CASE)
            .id;
        let repo_scope: Vec<RepoId> = repos.iter().map(|(repo, _)| *repo).collect();
        let scope = (!repos.is_empty()).then(|| RunScope {
            repos: repos.into_iter().collect(),
        });
        let run = store
            .create_run(NewRun {
                graph_snapshot: GraphSnapshot {
                    scope,
                    ..run_snapshot()
                },
                // B is queued before A, against their `RunId` order (UUIDv7, minted in leg order).
                queued_at: at + TimeDelta::seconds(if leg == 'B' { -1 } else { offset }),
                ..new_run(ids::PROJECT_HTUI, item, repo_scope)
            })
            .await
            .expect(CASE)
            .id;
        runs.push((item, run));
    }
    let [
        (_, a),
        (_, b),
        (c_item, c),
        (_, d),
        (_, e),
        (_, f),
        (_, g),
        (_, h),
        (_, i),
        (_, j),
    ] = runs[..]
    else {
        panic!("{CASE}: ten runs were queued")
    };

    let owner = Uuid::now_v7();
    let claimed_at = at + TimeDelta::minutes(1);
    let claim = |run: RunId| store.claim_run(run, ids::BOX, owner, claimed_at, LEASE);

    assert_eq!(
        claim(a).await.expect(CASE),
        Claim::Admitted,
        "{CASE}: A, isolated on core's src/, is alone on the box"
    );
    assert_eq!(
        claim(b).await.expect(CASE),
        Claim::Admitted,
        "{CASE}: B, isolated on core's docs/, runs beside A (criterion 15)"
    );
    for run in [a, b] {
        assert!(
            store
                .transition_run(
                    run,
                    RunStatus::Running,
                    RunStatus::AwaitingApproval,
                    claimed_at
                )
                .await
                .expect(CASE),
            "{CASE}: the admitted run parks at a gate"
        );
    }

    assert_eq!(
        claim(c).await.expect(CASE),
        Claim::Overlaps {
            with: a,
            rule: OverlapRule::Paths
        },
        "{CASE}: C's src/lib/ is inside parked A's src/ (rule P)"
    );
    assert_eq!(
        run_row(CASE, store, c).await.status,
        RunStatus::Queued,
        "{CASE}: a refused claim writes nothing to the run"
    );
    assert_eq!(
        state_of(CASE, store, c_item).await,
        ItemState::Queued,
        "{CASE}: nor to its item"
    );
    assert_eq!(
        claim(d).await.expect(CASE),
        Claim::Overlaps {
            with: b,
            rule: OverlapRule::NotIsolated
        },
        "{CASE}: D is not isolated on core (rule I) and overlaps A and B; B was queued first"
    );
    assert_eq!(
        claim(e).await.expect(CASE),
        Claim::Overlaps {
            with: b,
            rule: OverlapRule::Local
        },
        "{CASE}: E is local on core (rule L), and B is the first live run"
    );
    assert_eq!(
        claim(f).await.expect(CASE),
        Claim::Overlaps {
            with: b,
            rule: OverlapRule::Paths
        },
        "{CASE}: F declared no path, which is the whole repo, so B's docs/ is inside it"
    );

    assert_eq!(
        claim(g).await.expect(CASE),
        Claim::Admitted,
        "{CASE}: G is on web alone, and the parked runs hold no slot (criterion 16)"
    );
    assert_eq!(
        claim(h).await.expect(CASE),
        Claim::Admitted,
        "{CASE}: H is on web's docs/, disjoint from G's src/"
    );
    assert_eq!(
        DEFAULT_MAX_CONCURRENT_ITEMS, 2,
        "{CASE}: the next leg reads as it does because the default is two"
    );
    assert_eq!(
        claim(i).await.expect(CASE),
        Claim::SlotFull {
            running: 2,
            limit: 2
        },
        "{CASE}: I overlaps nothing, but G and H fill the box"
    );
    assert_eq!(
        run_row(CASE, store, i).await.status,
        RunStatus::Queued,
        "{CASE}: a full box writes nothing either"
    );
    assert_eq!(
        claim(j).await.expect(CASE),
        Claim::SlotFull {
            running: 2,
            limit: 2
        },
        "{CASE}: J overlaps G's src/ too, but the full box is decided first (blueprint F-E)"
    );
    assert_eq!(
        run_row(CASE, store, j).await.status,
        RunStatus::Queued,
        "{CASE}: and J stays queued"
    );
}

/// MOD-37 R-29: `queued_at` is kept to the microsecond, as `timestamptz` keeps it, so two runs
/// queued inside one microsecond tie and the tie breaks on `id`.
///
/// Mirrors `claim_run_applies_the_isolation_and_path_rules`. The lower `RunId` is queued 500 ns
/// after the higher one, inside the same microsecond: a store that kept the nanoseconds would put
/// the higher id first in `(queued_at, id)` order, and C's overlap would name it.
pub(super) async fn queued_at_ties_inside_a_microsecond_break_on_id<S: WriteStore>(store: &S) {
    const CASE: &str = "queued_at_ties_inside_a_microsecond_break_on_id";
    let core = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", true))
        .await
        .expect(CASE)
        .id;
    let isolated = |prefix: &str| RepoScope {
        isolated: true,
        local: false,
        prefixes: vec![prefix.to_owned()],
    };
    // `seam_clock` is on a whole microsecond, so `base + 500ns` is inside the same one.
    let base = seam_clock();
    let (low, high) = {
        let (one, two) = (RunId::new(), RunId::new());
        (one.min(two), two.max(one))
    };
    let legs = [
        (
            'A',
            low,
            base + TimeDelta::nanoseconds(500),
            isolated("src/"),
        ),
        ('B', high, base, isolated("docs/")),
        (
            'C',
            RunId::new(),
            base + TimeDelta::seconds(1),
            RepoScope::default(),
        ),
    ];
    let mut runs = Vec::new();
    for (leg, id, queued_at, repo) in legs {
        let item = store
            .mint_item(new_item(
                ids::PROJECT_HTUI,
                ids::KIND_HTUI_FEAT,
                &format!("Leg {leg}"),
            ))
            .await
            .expect(CASE)
            .id;
        let run = store
            .create_run(NewRun {
                id,
                graph_snapshot: GraphSnapshot {
                    scope: Some(RunScope {
                        repos: [(core, repo)].into_iter().collect(),
                    }),
                    ..run_snapshot()
                },
                queued_at,
                ..new_run(ids::PROJECT_HTUI, item, vec![core])
            })
            .await
            .expect(CASE)
            .id;
        runs.push(run);
    }
    let [_, _, c] = runs[..] else {
        panic!("{CASE}: three runs were queued")
    };

    assert_eq!(
        run_row(CASE, store, low).await.queued_at,
        base,
        "{CASE}: the 500 ns past the microsecond are not kept (R-29)"
    );
    assert_eq!(
        run_row(CASE, store, high).await.queued_at,
        base,
        "{CASE}: the higher id's queued_at reads back as written"
    );

    let owner = Uuid::now_v7();
    let claimed_at = base + TimeDelta::minutes(1);
    let claim = |run: RunId| store.claim_run(run, ids::BOX, owner, claimed_at, LEASE);
    for run in [low, high] {
        assert_eq!(
            claim(run).await.expect(CASE),
            Claim::Admitted,
            "{CASE}: the two isolated runs on disjoint paths both run"
        );
        assert!(
            store
                .transition_run(
                    run,
                    RunStatus::Running,
                    RunStatus::AwaitingApproval,
                    claimed_at
                )
                .await
                .expect(CASE),
            "{CASE}: the admitted run parks at a gate and frees its slot"
        );
    }

    assert_eq!(
        claim(c).await.expect(CASE),
        Claim::Overlaps {
            with: low,
            rule: OverlapRule::NotIsolated
        },
        "{CASE}: the two runs tie on queued_at, so the lower id is the first overlap"
    );
}

/// MOD-37 R-6: [`WriteStore::create_phase_agents`] writes a phase's candidates all or nothing,
/// and a project's delete reach counts what it wrote.
///
/// The rows are read back through `delete_reach` because `phase_agents` and `resolve_graph` are
/// inherent reads, on neither trait. `written_phase_agents_answer_every_reader` reads them back
/// on `MemStore`, and `pg_criteria.rs::inherent_orchestration_reads_answer_the_fixture` compares
/// Postgres with it.
pub(super) async fn phase_agents_are_written_whole_and_counted<S: WriteStore>(store: &S) {
    const CASE: &str = "phase_agents_are_written_whole_and_counted";
    let implement = ids::PHASE_HTUI_IMPLEMENT;
    let row = |phase: PhaseId, position: i32, agent_id: AgentId, model: &str| PhaseAgent {
        phase_id: phase,
        position,
        agent_id,
        model: model.to_owned(),
    };
    assert_eq!(
        phase_agent_count(CASE, store).await,
        0,
        "{CASE}: the fixture seeds no phase_agent row"
    );

    store
        .create_phase_agents(
            implement,
            &[
                row(implement, 1, ids::AGENT_AGY, "opus"),
                row(implement, 0, ids::AGENT_CLAUDE, "sonnet"),
            ],
        )
        .await
        .expect(CASE);
    assert_eq!(
        phase_agent_count(CASE, store).await,
        2,
        "{CASE}: two rows written out of position order are both stored"
    );

    let other = store
        .phases(ids::GRAPH_HTUI_FEAT)
        .await
        .expect(CASE)
        .into_iter()
        .find(|phase| phase.id != implement)
        .unwrap_or_else(|| panic!("{CASE}: the FEAT graph has another phase"))
        .id;
    let unknown = PhaseId::new();
    let refusals = [
        (
            "a row that names another phase",
            implement,
            vec![row(other, 5, ids::AGENT_CLAUDE, "sonnet")],
        ),
        (
            "a phase that names no row",
            unknown,
            vec![row(unknown, 0, ids::AGENT_CLAUDE, "sonnet")],
        ),
        (
            "an agent that names no row",
            implement,
            vec![row(implement, 5, AgentId::new(), "sonnet")],
        ),
        (
            "a taken position",
            implement,
            vec![row(implement, 0, ids::AGENT_AGY, "opus")],
        ),
        (
            "a good row beside a taken one",
            implement,
            vec![
                row(implement, 5, ids::AGENT_CLAUDE, "sonnet"),
                row(implement, 1, ids::AGENT_CLAUDE, "sonnet"),
            ],
        ),
        (
            "one position twice in the batch",
            implement,
            vec![
                row(implement, 6, ids::AGENT_CLAUDE, "sonnet"),
                row(implement, 6, ids::AGENT_AGY, "opus"),
            ],
        ),
    ];
    for (what, phase, rows) in refusals {
        let answer = store.create_phase_agents(phase, &rows).await;
        assert!(
            matches!(answer, Err(StoreError::Constraint(_))),
            "{CASE}: {what} is a constraint refusal, not {answer:?}"
        );
        assert_eq!(
            phase_agent_count(CASE, store).await,
            2,
            "{CASE}: {what} writes nothing"
        );
    }

    store
        .create_phase_agents(unknown, &[])
        .await
        .unwrap_or_else(|err| panic!("{CASE}: an empty slice checks nothing, not {err:?}"));
    assert_eq!(
        phase_agent_count(CASE, store).await,
        2,
        "{CASE}: and writes nothing"
    );
}

/// MOD-37 R-5 (ANA-2 §4.2 "done + skipped"): [`WriteStore::pass_step`] moves a `running` step
/// to `done` with `gate_outcome = 'skipped'`, under the walk's fence. A step that is not
/// `running` answers `Ok(false)`; a fence the run does not carry is `Fenced`; both write nothing.
pub(super) async fn pass_step_writes_done_and_skipped_under_the_fence<S: WriteStore>(store: &S) {
    const CASE: &str = "pass_step_writes_done_and_skipped_under_the_fence";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let later = at + TimeDelta::minutes(3);
    let (run, step) = leased_step(CASE, store, a, at).await;
    let running = |position: i32| async move {
        let id = store
            .create_step(new_run_step(run, position, 1, 0))
            .await
            .expect(CASE)
            .id;
        assert!(
            store
                .transition_step(id, StepStatus::Pending, StepStatus::Running, at)
                .await
                .expect(CASE),
            "{CASE}: step {position} starts"
        );
        id
    };
    assert!(
        store
            .transition_step(step, StepStatus::Pending, StepStatus::Running, at)
            .await
            .expect(CASE),
        "{CASE}: the step starts"
    );

    assert!(
        store
            .pass_step(StepFence::Lease(a), step, Some("verdict: odd"), later)
            .await
            .expect(CASE),
        "{CASE}: a running step passes under its run's lease"
    );
    let row = step_row(CASE, store, run, step).await;
    assert_eq!(
        (
            row.status,
            row.gate_outcome,
            row.gate_note.as_deref(),
            row.finished_at
        ),
        (
            StepStatus::Done,
            Some(GateOutcome::Skipped),
            Some("verdict: odd"),
            Some(later),
        ),
        "{CASE}: done, skipped, the note and the instant"
    );
    assert!(
        !store
            .pass_step(
                StepFence::Lease(a),
                step,
                Some("again"),
                later + TimeDelta::minutes(1)
            )
            .await
            .expect(CASE),
        "{CASE}: a second pass finds the step `done`"
    );
    assert_eq!(
        step_row(CASE, store, run, step).await,
        row,
        "{CASE}: the refused pass wrote nothing"
    );
    // Review L3: the fence is checked before the status, so a stale lease is told it lost the
    // run even over a step that is no longer `running`, rather than "not running".
    let stale = store
        .pass_step(StepFence::Lease(b), step, Some("stale"), later)
        .await;
    assert!(
        matches!(stale, Err(StoreError::Fenced { step: s }) if s == step),
        "{CASE}: a pass of a `done` step under another lease is fenced, got {stale:?}"
    );
    assert_eq!(
        step_row(CASE, store, run, step).await,
        row,
        "{CASE}: the fenced pass of a `done` step wrote nothing"
    );

    let quiet = running(1).await;
    assert!(
        store
            .pass_step(StepFence::Lease(a), quiet, None, later)
            .await
            .expect(CASE),
        "{CASE}: a pass with nothing to say passes"
    );
    let row = step_row(CASE, store, run, quiet).await;
    assert_eq!(
        (row.status, row.gate_outcome, row.gate_note),
        (StepStatus::Done, Some(GateOutcome::Skipped), None),
        "{CASE}: no note keeps `gate_note` NULL"
    );

    let pending = store
        .create_step(new_run_step(run, 2, 1, 0))
        .await
        .expect(CASE)
        .id;
    let before = step_row(CASE, store, run, pending).await;
    assert!(
        !store
            .pass_step(StepFence::Lease(a), pending, None, later)
            .await
            .expect(CASE),
        "{CASE}: a pending step does not pass"
    );
    assert_eq!(step_row(CASE, store, run, pending).await, before);

    let live = running(3).await;
    let before = step_row(CASE, store, run, live).await;
    for fence in [StepFence::Lease(b), StepFence::Unleased] {
        let refused = store.pass_step(fence, live, Some("stale"), later).await;
        assert!(
            matches!(refused, Err(StoreError::Fenced { step: s }) if s == live),
            "{CASE}: a pass under {fence:?} is fenced, got {refused:?}"
        );
    }
    assert_eq!(
        step_row(CASE, store, run, live).await,
        before,
        "{CASE}: the fenced passes wrote nothing"
    );

    let unknown = StepId::new();
    let missing = store
        .pass_step(StepFence::Lease(a), unknown, None, later)
        .await;
    assert!(
        matches!(
            missing,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an unknown step is NotFound, got {missing:?}"
    );
}

/// MOD-37 R-5: [`WriteStore::park_step`] moves the step and its run to `awaiting_approval` in one
/// transaction, or writes nothing. The run moved first is [`ParkOutcome::RunMoved`], the step
/// moved first [`ParkOutcome::StepMoved`]. MOD-144: the item row is never written; it reads
/// `needs you` from the parked run, and a `blocked` item stays `blocked`.
pub(super) async fn park_step_moves_step_run_and_item_or_nothing<S: WriteStore>(store: &S) {
    const CASE: &str = "park_step_moves_step_run_and_item_or_nothing";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let item = ids::HTUI_ANA_2;
    let (run, pending) = leased_step(CASE, store, a, at).await;
    let running = |position: i32| async move {
        let id = store
            .create_step(new_run_step(run, position, 1, 0))
            .await
            .expect(CASE)
            .id;
        assert!(
            store
                .transition_step(id, StepStatus::Pending, StepStatus::Running, at)
                .await
                .expect(CASE),
            "{CASE}: step {position} starts"
        );
        id
    };
    let rows = |step: StepId| async move {
        (
            step_row(CASE, store, run, step).await.status,
            run_row(CASE, store, run).await.status,
            state_of(CASE, store, item).await,
        )
    };
    let live = running(1).await;
    assert_eq!(
        rows(live).await,
        (StepStatus::Running, RunStatus::Running, ItemState::Running),
        "{CASE}: the claimed run reads the item `running`"
    );

    let unknown = StepId::new();
    let missing = store.park_step(StepFence::Lease(a), unknown).await;
    assert!(
        matches!(
            missing,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an unknown step is NotFound, got {missing:?}"
    );
    for fence in [StepFence::Lease(b), StepFence::Unleased] {
        let refused = store.park_step(fence, live).await;
        assert!(
            matches!(refused, Err(StoreError::Fenced { step: s }) if s == live),
            "{CASE}: a park under {fence:?} is fenced, got {refused:?}"
        );
    }
    assert_eq!(
        rows(live).await,
        (StepStatus::Running, RunStatus::Running, ItemState::Running),
        "{CASE}: the fenced parks wrote nothing"
    );
    // Review L3: the fence is checked before the step's status, so a stale lease is `Fenced`
    // over a `pending` step too, not `StepMoved`.
    let stale = store.park_step(StepFence::Lease(b), pending).await;
    assert!(
        matches!(stale, Err(StoreError::Fenced { step: s }) if s == pending),
        "{CASE}: a park of a `pending` step under another lease is fenced, got {stale:?}"
    );
    assert_eq!(
        rows(pending).await,
        (StepStatus::Pending, RunStatus::Running, ItemState::Running),
        "{CASE}: the fenced park of a `pending` step wrote nothing"
    );

    assert_eq!(
        store
            .park_step(StepFence::Lease(a), pending)
            .await
            .expect(CASE),
        ParkOutcome::StepMoved,
        "{CASE}: a step that is not running is refused"
    );
    assert_eq!(
        rows(pending).await,
        (StepStatus::Pending, RunStatus::Running, ItemState::Running),
        "{CASE}: the refused park wrote nothing"
    );

    assert!(
        store
            .transition_run(run, RunStatus::Running, RunStatus::AwaitingApproval, at)
            .await
            .expect(CASE),
        "{CASE}: another writer parks the run first"
    );
    assert_eq!(
        store
            .park_step(StepFence::Lease(a), live)
            .await
            .expect(CASE),
        ParkOutcome::RunMoved,
        "{CASE}: a run that is not running is refused"
    );
    assert_eq!(
        rows(live).await,
        (
            StepStatus::Running,
            RunStatus::AwaitingApproval,
            ItemState::NeedsYou
        ),
        "{CASE}: the step stays running; the item reads the run's park"
    );
    assert!(
        store
            .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, at)
            .await
            .expect(CASE),
        "{CASE}: the run resumes"
    );

    assert_eq!(
        store
            .park_step(StepFence::Lease(a), live)
            .await
            .expect(CASE),
        ParkOutcome::Parked,
        "{CASE}: a running step of a running run parks"
    );
    assert_eq!(
        rows(live).await,
        (
            StepStatus::AwaitingApproval,
            RunStatus::AwaitingApproval,
            ItemState::NeedsYou,
        ),
        "{CASE}: the step and the run move together; the item reads `needs you`"
    );
    assert_eq!(
        item_row(CASE, store, item).await.status,
        Status::Open,
        "{CASE}: MOD-144: the park writes nothing to the item"
    );

    // A blocked item: the park lands and the item stays `blocked`.
    assert!(
        store
            .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, at)
            .await
            .expect(CASE),
        "{CASE}: the run resumes again"
    );
    assert!(
        store
            .transition(item, Status::Open, Status::Blocked)
            .await
            .expect(CASE),
        "{CASE}: the item moves open -> blocked"
    );
    let next = running(2).await;
    assert_eq!(
        store
            .park_step(StepFence::Lease(a), next)
            .await
            .expect(CASE),
        ParkOutcome::Parked,
        "{CASE}: an item another writer moved does not refuse the park"
    );
    assert_eq!(
        rows(next).await,
        (
            StepStatus::AwaitingApproval,
            RunStatus::AwaitingApproval,
            ItemState::Blocked,
        ),
        "{CASE}: the blocked item is left where it is"
    );
}

/// `phase_agent` rows the `htui` project's delete would take.
pub(super) async fn phase_agent_count<S: WriteStore>(case: &str, store: &S) -> u64 {
    store
        .delete_reach(DeleteTarget::Project(ids::PROJECT_HTUI))
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: the fixture project has a reach"))
        .phase_agents
}

/// A tag list from string literals, in the order given (the store cases pass tags out of byte
/// order on purpose).
pub(super) fn tags(list: &[&str]) -> Vec<String> {
    list.iter().map(|tag| (*tag).to_owned()).collect()
}

/// Mints a FEAT item of the `htui` project that requires `required` (MOD-7 milestone 3, D93: the
/// tags ride on the mint, not on a later edit).
pub(super) async fn mint_tagged<S: WriteStore>(
    case: &str,
    store: &S,
    title: &str,
    required: &[&str],
) -> ItemId {
    store
        .mint_item(NewItem {
            required_tags: tags(required),
            ..new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, title)
        })
        .await
        .expect(case)
        .id
}

/// `R-ORCH-10` at claim (ANA-2 §4.10, MOD-7 milestone 3 D80): a run whose item requires a tag the
/// box has neither probed nor declared is refused by name, and that refusal is the one that
/// writes. Inside the admission transaction the run moves `queued -> failed` with
/// [`missing_tags_failure`]'s sentence and its item `open -> blocked`; no slot is taken, the
/// verdict is not repeated, and once the box declares the tags the reopened item runs. The
/// engine's half (the note, and the refusal that is not re-queued) is the `htui-orch` claim-time
/// case.
pub(super) async fn claim_run_fails_a_run_whose_item_needs_a_tag_the_box_lacks<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "claim_run_fails_a_run_whose_item_needs_a_tag_the_box_lacks";
    let owner = Uuid::now_v7();
    let at = seam_clock();

    let ana = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(ana, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: ANA-2's untagged run is admitted, one of the box's two slots"
    );

    // `rust` is probed on the fixture box; `vulkan` is doubled to pin the dedup, and the list is
    // given out of byte order to pin the sort.
    let item = mint_tagged(
        CASE,
        store,
        "Tagged",
        &["rust", "vulkan", "docker", "vulkan"],
    )
    .await;
    let run = store
        .create_run(new_run(ids::PROJECT_HTUI, item, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        state_of(CASE, store, item).await,
        ItemState::Queued,
        "{CASE}: the tagged item reads `queued` from its run"
    );

    let missing = tags(&["docker", "vulkan"]);
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::MissingTags {
            missing: missing.clone()
        },
        "{CASE}: the missing tags, in byte order and deduplicated"
    );
    let failed = run_row(CASE, store, run).await;
    assert_eq!(
        failed.status,
        RunStatus::Failed,
        "{CASE}: the refusal failed the run"
    );
    assert_eq!(
        failed.failure,
        Some(missing_tags_failure(&missing)),
        "{CASE}: run.failure is the one sentence"
    );
    assert_eq!(
        failed.failure.as_deref(),
        Some("missing tags: docker, vulkan"),
        "{CASE}: byte for byte (ANA-2 §4.10)"
    );
    assert_eq!(
        failed.finished_at,
        Some(at),
        "{CASE}: finished at the caller's clock"
    );
    assert_eq!(
        failed.executing_box_id, None,
        "{CASE}: the refused run never executed"
    );
    assert_eq!(failed.started_at, None, "{CASE}: nor started");
    assert_eq!(failed.lease_box_id, None, "{CASE}: and holds no lease");
    assert_eq!(
        failed.lease_expires_at, None,
        "{CASE}: no lease expiry either"
    );
    assert_eq!(
        item_row(CASE, store, item).await.status,
        Status::Blocked,
        "{CASE}: MOD-144: the item moved open -> blocked in the same transaction"
    );

    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::NotClaimable,
        "{CASE}: a failed run is not claimable again"
    );
    assert_eq!(
        run_row(CASE, store, run).await,
        failed,
        "{CASE}: and the second claim wrote nothing"
    );

    let clean = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_CLEAN_1, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(clean, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the second running run on a box of two: the failed run took no slot"
    );

    assert!(
        store
            .transition_run(clean, RunStatus::Running, RunStatus::AwaitingApproval, at)
            .await
            .expect(CASE),
        "{CASE}: CLEAN-1's run parks, freeing its slot"
    );
    assert!(
        store
            .transition(item, Status::Blocked, Status::Open)
            .await
            .expect(CASE),
        "{CASE}: the blocked item reopens"
    );
    let edited = store
        .edit_box(
            ids::BOX,
            0,
            BoxEdit {
                declared_tags: Some(tags(&["docker", "gpu", "vulkan"])),
                quirks: None,
                executor: None,
            },
        )
        .await
        .expect(CASE);
    assert!(
        matches!(edited, CasOutcome::Applied(_)),
        "{CASE}: the box declares the missing tags"
    );
    let rerun = store
        .create_run(new_run(ids::PROJECT_HTUI, item, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(rerun, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: with the tags declared the item's fresh run is admitted"
    );
    assert_eq!(
        state_of(CASE, store, item).await,
        ItemState::Running,
        "{CASE}: and its item reads `running`"
    );
}

/// `R-ORCH-10`'s place in the claim order (MOD-7 milestone 3, D81): `NotFound`, `NotClaimable`,
/// **`MissingTags`**, `SlotFull`, `Overlaps`. A run that is not claimable is answered so and
/// nothing is written, even when its item lacks tags; a tagged run is refused by name before the
/// overlap and before the full box, because a permanent refusal wins over a transient one.
pub(super) async fn claim_run_checks_tags_after_claimability_and_before_the_slot<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "claim_run_checks_tags_after_claimability_and_before_the_slot";
    let owner = Uuid::now_v7();
    let at = seam_clock();

    // Claimability first: a cancelled run is not claimable, and nothing is written.
    let cancelled_item = mint_tagged(CASE, store, "Cancelled", &["vulkan"]).await;
    let cancelled = store
        .create_run(new_run(ids::PROJECT_HTUI, cancelled_item, Vec::new()))
        .await
        .expect(CASE)
        .id;
    store
        .finish_run(cancelled, RunStatus::Cancelled, None, at)
        .await
        .expect(CASE);
    assert_eq!(
        store
            .claim_run(cancelled, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::NotClaimable,
        "{CASE}: claimability is decided before the tags"
    );
    let row = run_row(CASE, store, cancelled).await;
    assert_eq!(
        row.status,
        RunStatus::Cancelled,
        "{CASE}: the cancelled run stays cancelled"
    );
    assert_eq!(row.failure, None, "{CASE}: and carries no failure");
    assert_eq!(
        item_row(CASE, store, cancelled_item).await.status,
        Status::Open,
        "{CASE}: its item is not blocked: nothing was written"
    );

    // Before the overlap: a tagged run that also overlaps is refused for its tags.
    let repo = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", true))
        .await
        .expect(CASE)
        .id;
    let ana = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, vec![repo]))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(ana, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: ANA-2's run holds the repo"
    );
    let overlapping_item = mint_tagged(CASE, store, "Overlapping", &["vulkan"]).await;
    let overlapping = store
        .create_run(new_run(ids::PROJECT_HTUI, overlapping_item, vec![repo]))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(overlapping, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::MissingTags {
            missing: tags(&["vulkan"])
        },
        "{CASE}: the tags are decided before the overlap with ANA-2's run"
    );
    assert_eq!(
        item_row(CASE, store, overlapping_item).await.status,
        Status::Blocked,
        "{CASE}: and the overlapping item is blocked"
    );

    // Control: an untagged run on the same repo meets the overlap, so ANA-2's run really held it.
    // Taken before CLEAN-1's claim, while ANA-2's run holds one of two slots.
    let overlap_control_item = mint_tagged(CASE, store, "Overlap control", &[]).await;
    let overlap_control = store
        .create_run(new_run(ids::PROJECT_HTUI, overlap_control_item, vec![repo]))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(overlap_control, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Overlaps {
            with: ana,
            rule: OverlapRule::NotIsolated
        },
        "{CASE}: an untagged run is refused for the overlap: ANA-2's run really held the repo"
    );

    // Before the slot: fill the box, then a tagged run is still refused for its tags.
    let clean = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_CLEAN_1, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(clean, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: CLEAN-1's run takes the second of two slots"
    );
    let full_item = mint_tagged(CASE, store, "Full box", &["docker"]).await;
    let full = store
        .create_run(new_run(ids::PROJECT_HTUI, full_item, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(full, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::MissingTags {
            missing: tags(&["docker"])
        },
        "{CASE}: the tags are decided before the full box"
    );

    // Control: an untagged run meets the full box, so the box really was full.
    let control_item = mint_tagged(CASE, store, "Control", &[]).await;
    let control = store
        .create_run(new_run(ids::PROJECT_HTUI, control_item, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(control, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::SlotFull {
            running: 2,
            limit: 2
        },
        "{CASE}: an untagged run is refused for the full box"
    );
}

/// ANA-2 §4.9: the heartbeat is a compare-and-set on `lease_owner` and the sweep takes an expired
/// lease from whoever held it. The `MemStore` twin is
/// `mem.rs::a_lease_refresh_is_a_cas_on_its_owner_and_the_sweep_adopts_it`.
///
/// `lease_owner` is deliberately not a [`Run`] field, so ownership is asserted only through what
/// `refresh_lease` answers (blueprint F-S).
pub(super) async fn lease_refresh_is_a_cas_on_owner<S: WriteStore>(store: &S) {
    const CASE: &str = "lease_refresh_is_a_cas_on_owner";
    let first_owner = Uuid::now_v7();
    let second_owner = Uuid::now_v7();
    let at = seam_clock();
    let run = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(run, ids::BOX, first_owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the run is admitted"
    );

    let extended = TimeDelta::minutes(10);
    assert!(
        store
            .refresh_lease(run, first_owner, extended)
            .await
            .expect(CASE),
        "{CASE}: the owner extends its own lease"
    );
    assert_leased_for(
        CASE,
        &run_row(CASE, store, run).await,
        extended,
        "the new expiry is stored",
    );
    let before = run_row(CASE, store, run).await;
    assert!(
        !store
            .refresh_lease(run, second_owner, TimeDelta::minutes(15))
            .await
            .expect(CASE),
        "{CASE}: a stranger's heartbeat is zero rows, which means abandon"
    );
    assert_eq!(
        run_row(CASE, store, run).await,
        before,
        "{CASE}: a refused heartbeat writes nothing"
    );
    let unknown = store
        .refresh_lease(RunId::new(), first_owner, extended)
        .await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "run", .. })),
        "{CASE}: an unknown run is NotFound, got {unknown:?}"
    );

    let swept = TimeDelta::minutes(15);
    assert!(
        store
            .adopt_runs(ids::BOX, second_owner, swept)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: a live lease is not abandoned"
    );
    assert!(
        store
            .refresh_lease(run, first_owner, TimeDelta::zero())
            .await
            .expect(CASE),
        "{CASE}: the first owner's lease lapses (MOD-40: a zero TTL)"
    );
    let adopted = store
        .adopt_runs(ids::BOX, second_owner, swept)
        .await
        .expect(CASE);
    assert_eq!(
        adopted.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![run],
        "{CASE}: the expired lease is adopted"
    );
    assert_leased_for(
        CASE,
        &adopted[0],
        swept,
        "the adopted row carries the sweeper's expiry",
    );
    assert!(
        !store
            .refresh_lease(run, first_owner, swept)
            .await
            .expect(CASE),
        "{CASE}: the old owner has lost it"
    );
    assert!(
        store
            .refresh_lease(run, second_owner, swept)
            .await
            .expect(CASE),
        "{CASE}: and the sweeper holds it"
    );
    assert!(
        store
            .refresh_lease(run, second_owner, TimeDelta::zero())
            .await
            .expect(CASE),
        "{CASE}: the sweeper's lease lapses (MOD-40: a zero TTL)"
    );
    assert!(
        store
            .adopt_runs(ids::BOX, second_owner, TimeDelta::minutes(5))
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: a process never adopts its own lease, even expired (plan D88)"
    );
    assert_eq!(
        store
            .adopt_runs(ids::BOX, first_owner, TimeDelta::minutes(5))
            .await
            .expect(CASE)
            .iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        vec![run],
        "{CASE}: but a stranger's sweep adopts it"
    );
    assert!(
        store
            .adopt_runs(BoxId::new(), second_owner, TimeDelta::zero())
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: a box that does not exist adopts nothing rather than refusing"
    );
}

/// Plan D87: `take_lease` moves a lease only when it is the taker's own or has expired, and only
/// on a `running` or `awaiting_approval` run executing on the taker's box.
///
/// `lease_owner` is not a [`Run`] field, so who holds the lease after each take is asserted
/// through what [`WriteStore::refresh_lease`] answers, as `lease_refresh_is_a_cas_on_owner` does.
pub(super) async fn take_lease_moves_only_our_own_or_an_expired_lease<S: WriteStore>(store: &S) {
    const CASE: &str = "take_lease_moves_only_our_own_or_an_expired_lease";
    let (x, y, z) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let minutes = TimeDelta::minutes;
    let run = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(run, ids::BOX, x, at, minutes(5))
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: X claims the run for five minutes"
    );

    let before = run_row(CASE, store, run).await;
    assert!(
        !store
            .take_lease(run, ids::BOX, y, minutes(10))
            .await
            .expect(CASE),
        "{CASE}: X's lease is live, so Y cannot take it"
    );
    assert_eq!(
        run_row(CASE, store, run).await,
        before,
        "{CASE}: a refused take writes nothing"
    );
    assert!(
        store
            .take_lease(run, ids::BOX, x, minutes(10))
            .await
            .expect(CASE),
        "{CASE}: X renews its own live lease"
    );
    assert_leased_for(
        CASE,
        &run_row(CASE, store, run).await,
        minutes(10),
        "the renewal stores the new expiry",
    );
    assert!(
        store
            .refresh_lease(run, x, TimeDelta::zero())
            .await
            .expect(CASE),
        "{CASE}: X's lease lapses (MOD-40: a zero TTL)"
    );
    assert!(
        store
            .take_lease(run, ids::BOX, y, minutes(9))
            .await
            .expect(CASE),
        "{CASE}: once X's lease has expired, Y takes it"
    );
    assert!(
        !store.refresh_lease(run, x, minutes(9)).await.expect(CASE),
        "{CASE}: X has lost it"
    );
    assert!(
        store.refresh_lease(run, y, minutes(9)).await.expect(CASE),
        "{CASE}: Y holds it"
    );

    assert!(
        store
            .transition_run(
                run,
                RunStatus::Running,
                RunStatus::AwaitingApproval,
                at + minutes(11)
            )
            .await
            .expect(CASE),
        "{CASE}: the run parks at a gate"
    );
    assert!(
        store
            .refresh_lease(run, y, TimeDelta::zero())
            .await
            .expect(CASE),
        "{CASE}: Y releases the lease at the park (lease_expires_at = now)"
    );
    assert!(
        store
            .take_lease(run, ids::BOX, z, minutes(19))
            .await
            .expect(CASE),
        "{CASE}: a released lease on a parked run is Z's to take"
    );
    let taken = run_row(CASE, store, run).await;
    assert_eq!(
        taken.lease_box_id,
        Some(ids::BOX),
        "{CASE}: the take writes the box"
    );
    assert_leased_for(
        CASE,
        &taken,
        minutes(19),
        "the take writes the box and the expiry",
    );
    assert!(
        !store
            .take_lease(run, BoxId::new(), z, minutes(10))
            .await
            .expect(CASE),
        "{CASE}: a run executing on another box is not takeable"
    );

    let queued_item = store
        .mint_item(new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "Queued"))
        .await
        .expect(CASE)
        .id;
    let queued = store
        .create_run(new_run(ids::PROJECT_HTUI, queued_item, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert!(
        !store
            .take_lease(queued, ids::BOX, z, minutes(5))
            .await
            .expect(CASE),
        "{CASE}: an unclaimed queued run has no lease to take"
    );
    assert_eq!(
        run_row(CASE, store, queued).await.lease_expires_at,
        None,
        "{CASE}: and the refusal wrote none"
    );

    let finished = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_CLEAN_1, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(finished, ids::BOX, x, at, TimeDelta::zero())
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the second run is admitted, its lease lapsed at once"
    );
    store
        .finish_run(finished, RunStatus::Done, None, at + minutes(1))
        .await
        .expect(CASE);
    assert!(
        !store
            .take_lease(finished, ids::BOX, x, minutes(10))
            .await
            .expect(CASE),
        "{CASE}: a terminal run is not takeable, even by its own expired owner"
    );

    let unknown = store
        .take_lease(RunId::new(), ids::BOX, x, minutes(5))
        .await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "run", .. })),
        "{CASE}: an unknown run is NotFound, got {unknown:?}"
    );
}

/// Plan D139: `release_lease` is a compare-and-set on `lease_owner` that clears the owner. The
/// released run is then free to its own owner's sweep, which plan D88 refused while the owner
/// stayed on the row. A stranger's release writes nothing.
///
/// `lease_owner` is not a [`Run`] field, so who holds the lease is asserted through what
/// [`WriteStore::refresh_lease`] answers, as `lease_refresh_is_a_cas_on_owner` does.
pub(super) async fn release_lease_frees_the_run_for_its_own_sweep<S: WriteStore>(store: &S) {
    const CASE: &str = "release_lease_frees_the_run_for_its_own_sweep";
    let (x, y) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let minutes = TimeDelta::minutes;
    let run = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(run, ids::BOX, x, at, minutes(5))
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: X claims the run for five minutes"
    );

    let before = run_row(CASE, store, run).await;
    assert!(
        !store.release_lease(run, y).await.expect(CASE),
        "{CASE}: Y does not hold the lease, so Y's release is zero rows"
    );
    assert_eq!(
        run_row(CASE, store, run).await,
        before,
        "{CASE}: a refused release writes nothing"
    );
    assert!(
        store.refresh_lease(run, x, minutes(5)).await.expect(CASE),
        "{CASE}: the lease is still X's"
    );

    assert!(
        store.release_lease(run, x).await.expect(CASE),
        "{CASE}: X gives its own lease back"
    );
    let released = run_row(CASE, store, run).await;
    assert_eq!(
        released.lease_box_id,
        Some(ids::BOX),
        "{CASE}: the box that held the lease is kept"
    );
    assert_leased_for(
        CASE,
        &released,
        TimeDelta::zero(),
        "the expiry reads the store's now; the box that held the lease is kept",
    );
    assert!(
        !store.refresh_lease(run, x, minutes(10)).await.expect(CASE),
        "{CASE}: the owner is cleared, so X's late heartbeat matches no row"
    );
    assert!(
        !store.release_lease(run, x).await.expect(CASE),
        "{CASE}: a second release finds nothing of X's"
    );

    let adopted = store
        .adopt_runs(ids::BOX, x, minutes(10))
        .await
        .expect(CASE);
    assert_eq!(
        adopted.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![run],
        "{CASE}: X's own sweep adopts the released run (plan D88 no longer applies)"
    );
    assert!(
        store.refresh_lease(run, x, minutes(10)).await.expect(CASE),
        "{CASE}: the adoption made the lease X's again"
    );

    let unknown = store.release_lease(RunId::new(), x).await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "run", .. })),
        "{CASE}: an unknown run is NotFound, got {unknown:?}"
    );
}
