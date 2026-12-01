//! Runs the store conformance suite (blueprint B.9) over `MemStore`.
//!
//! The suite itself never names a concrete store: this file is the only place that binds the
//! cases of `docs/ANA-9.md` §4.1 / §4.2 / §7 to `MemStore`, so MOD-6 adds one more file like it
//! for `PgStore` and inherits the same seed data.
#![cfg(feature = "test-support")]

use htui_core::store::MemStore;
use htui_core::store::conformance;

#[tokio::test]
async fn mem_store_conformance() {
    conformance::run_all(|| async { MemStore::demo() }).await;
}

/// The read-only half of the suite (plan D96), bound to the same fixture.
///
/// A second binding rather than more cases in the first: `run_all` is generic over `WriteStore`,
/// and the point of `READ_CASES` is that its harness is generic over `ReadStore`, so MOD-2
/// milestone 9's `CacheStore` can be a target too. Running it here is what makes `MemStore` the
/// reference those two are compared against.
#[tokio::test]
async fn mem_store_read_conformance() {
    conformance::run_all_reads(|| async { MemStore::demo() }).await;
}

/// The worker log half of the suite (MOD-122 M2, blueprint F1), bound to the same fixture: a third
/// binding, because `run_all_worker_logs` is generic over `WriteStore + WorkerLogStore`.
#[tokio::test]
async fn mem_store_worker_log_conformance() {
    conformance::run_all_worker_logs(|| async { MemStore::demo() }).await;
}

/// The activity half of the suite (MOD-122 M3, blueprint F1), bound to the same fixture: a
/// fourth binding, because `run_all_activity` is generic over `WriteStore + ActivityStore`.
#[tokio::test]
async fn mem_store_activity_conformance() {
    conformance::run_all_activity(|| async { MemStore::demo() }).await;
}

/// The indexer lease half of the suite (MOD-159 M1 plan D3), bound to the same fixture: a fourth
/// binding, because `run_all_indexer_leases` is generic over `WriteStore + IndexerLeaseStore`.
#[tokio::test]
async fn mem_store_indexer_lease_conformance() {
    conformance::run_all_indexer_leases(|| async { MemStore::demo() }).await;
}

/// The enrolled target half of the suite (MOD-47 M3 plan T1a), bound to the same fixture: a ninth
/// binding, because `run_all_enrolled_targets` is generic over
/// `WriteStore + WorkerStore + ServerStore`.
#[tokio::test]
async fn mem_store_enrolled_target_conformance() {
    conformance::run_all_enrolled_targets(|| async { MemStore::demo() }).await;
}

/// The index change read half of the suite (MOD-159 M2 plan D3), bound to the same fixture: a
/// sixth binding, because `run_all_index_changes` is generic over `WriteStore + IndexChangesStore`.
#[tokio::test]
async fn mem_store_index_changes_conformance() {
    conformance::run_all_index_changes(|| async { MemStore::demo() }).await;
}

/// The near-duplicate check half of the suite (MOD-167 M2 plan S1-S9), bound to the same fixture:
/// an eighth binding, because `run_all_memory_neighbours` is generic over
/// `WriteStore + MemoryNeighbourStore`.
#[tokio::test]
async fn mem_store_memory_neighbour_conformance() {
    conformance::run_all_memory_neighbours(|| async { MemStore::demo() }).await;
}

/// The workspace read half of the suite (MOD-112 M1 plan D2-D5), bound to the same fixture: a
/// seventh binding, because `run_all_workspace_reads` is generic over `WriteStore + WorkerStore`.
#[tokio::test]
async fn mem_store_workspace_read_conformance() {
    assert_eq!(
        conformance::WORKSPACE_READ_CASES.len(),
        9,
        "MOD-112 M1-M2's seven workspace-read cases and MOD-136 M4's two"
    );
    conformance::run_all_workspace_reads(|| async { MemStore::demo() }).await;
}

/// MOD-136 S5: the readers the generic suite cannot reach (they are `MemStore`'s own, not the
/// traits') leave a live coordinator turn out: the top bar's count, the ready list and the queue
/// rows answer as without it, while a free-standing chat run on the same project still counts.
#[tokio::test]
async fn mem_store_run_readers_skip_a_coordinator_turn() {
    use htui_core::fixtures::ids;
    use htui_core::model::{ChatRunSpec, CoordinatorOwner, CoordinatorRunSpec, Scope};
    use htui_core::store::WriteStore as _;

    let store = MemStore::demo();
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    };
    let read = || async {
        (
            store.active_runs(&scope).await.expect("active_runs"),
            store
                .ready_items(&scope, ids::BOX)
                .await
                .expect("ready_items"),
            store.queue_rows(ids::BOX).await.expect("queue_rows"),
        )
    };
    let without = read().await;

    let turn = CoordinatorRunSpec::mint(
        CoordinatorOwner::Project(ids::PROJECT_HTUI),
        ids::BOX,
        ids::USER,
        ids::AGENT_CLAUDE,
        "sonnet".to_owned(),
    );
    store
        .start_coordinator_run(&turn)
        .await
        .expect("the turn starts");
    assert_eq!(
        read().await,
        without,
        "a live coordinator turn is in no run reader"
    );

    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        None,
    );
    store.start_chat_run(&chat).await.expect("the chat starts");
    assert_eq!(
        store.active_runs(&scope).await.expect("active_runs"),
        without.0 + 1,
        "a chat run on the same project still counts"
    );
}

#[tokio::test]
async fn demo_store_loads_the_fixture() {
    let store = MemStore::demo();
    assert_eq!(
        store.item_count(),
        13,
        "the §G fixture holds thirteen items"
    );
    assert_eq!(
        conformance::CASES.len(),
        513,
        "B.9's fifteen cases, MOD-2's five store-seam cases (plan D3), milestone 7's two quota \
         cases (plans D67 and D74), milestone 9's `set_step_prompt`, MOD-15 milestone 1's \
         twelve, one per entity group (plan D12), milestone 2's seed case (plan D7), MOD-4 \
         milestone 1's eleven for the run seam (plan D12), MOD-4 milestone 2's one for \
         `finish_run` (plan D7), MOD-4 milestone 3's one for `record_command_run` (plan D31), \
         MOD-4 milestone 5's four: the isolation and path rules (plan D83), `take_lease` \
         (plan D87), `interrupt_step` (plan D89) and `release_lease` (plan D139), MOD-7 \
         milestone 1's three for the box probe writer (plan D10), MOD-38's two close-out cases \
         (plan D4) and ten requirement cases (plan D9-D14), MOD-7 milestone 2's three for the \
         box editors' compare-and-set (plan D41), MOD-9 milestone 1's three for the template \
         writer (plan D1-D4), MOD-7 milestone 3's two for the claim-time capability check (plan \
         D80, D81), MOD-7 milestone 4's one for the path-inference writer (plan D104, D105), \
         MOD-9 milestone 3's six for the skill writers (plan D75-D79), and MOD-40 milestone 1's \
         six for the step fence (plan D1), MOD-40 milestone 2's three for the quota order \
         (plan D4) and three for the agent compare-and-set (plan D5), and one for the lease \
         TTL's range (MOD-40 plan D10), MOD-23's one for the per-box switch (plan D242), MOD-41 T1's four fence cases for the prompt, tree \
         and commit writes (plan D1), MOD-41 T7's three for the executor edit (plan D10), \
         MOD-51's two for the `box_probe_spec` writer (plan D7), MOD-42 T0's twelve relay \
         cases (plan D1-D5, D12, D13), MOD-24's one for the sweep's graph-only adoption \
         (plan D3b), MOD-13 milestone 2's one for the spec columns (plan D10), MOD-13 \
         milestone 3's one for the edit reason (plan D9), MOD-37's one for `queued_at`'s \
         microsecond (R-29), one for the `phase_agent` writer (R-6), two for the gate's \
         pass and park (R-5), MOD-26 T1's five persona cases (plan D3-D5), MOD-26 \
         milestone 2's three persona delete cases (plan D14), MOD-72's one for the \
         tool-call counts (plan D1-D3), MOD-13 milestone 5's one for hand-written rows \
         (plan D12), MOD-37 milestone 5's one for `run_step.opening` (R-48), MOD-11 T1's six \
         fenced-write cases (plan D13, B-4), MOD-11 T8's four command-queue cases (plan D14) and \
         MOD-69's two for the waiting-on-you reads (plan D2, D4), MOD-70 T0's nine follow-up cases \
         (plan D1-D5, D9), MOD-78's one for `lease_holds` (plan D1, D2), MOD-10 M4's one for the \
         secret columns (plan D7), MOD-12 M2's five queue-setting cases (plan D9), MOD-125 \
         M1's one for `run.workspace_id` (plan D3) its four for the stop verbs (plan D4, D7) \
         four for the claim's workspace gate (plan D5), one for the sweep's \
         settlement (plan D6) and one for a deleted workspace (blueprint F16), and MOD-137's \
         eighteen for the graph v2 writers and reads (plan D3-D11) and its review round's one \
         for a kept node's candidate and part slots (plan D10), MOD-146's two project type \
         cases (plan D7), MOD-163 M1's ten memory cases (plan D4, D6, D8), MOD-138 M1's \
         four for the walk validator (plan D9), five for the per-row writers' default \
         edges (plan D7), three for D12's usable graphs (plan D12) and its review round's one \
         for a kind's kept graph (A7), and MOD-144's nine for the item status reduction (ANA-35 §7.1) \
         and its review round's one for `block_if_idle` (R1 M1), and MOD-138 M2's one for the \
         closed `if` set (plan D4, W4) and its three for `record_branch` (plan D5, Q-A), and \
         MOD-138 M3's one for W5, a back `asks_you` beside another `asks_you` (plan D8, Q-3), \
         and MOD-147 M1's fourteen for the workspace scope row and owner documents (plan D1-D9, \
         amendments A1, A2), MOD-147 M2's seven for qualified keys, link reach, workspace \
         prefixes and graphs, scope-row runs and the upstream scope (plan D2-D9), and MOD-139 \
         M1's nine for divided fan-out's records (plan D1, D4-D6) and its follow-up's one for a \
         parent step in another run (F1), and MOD-139 M2's nine admission, abandonment and \
         part-input cases (plan D9, D12), and MOD-141 M2's three for the phase's judge and \
         deadline columns (plan D1, D2), MOD-150 M1's seven link-kind cases (plan D2-D7), and \
         MOD-125 M2's three for `pending_stops` (plan D1), one for M-3 (plan D9) and one for L-3 \
         (plan D10), and its review round's one for a cancel and a stop of one run (R1 M-1), \
         and MOD-152 T1's three for the command log (plan D1, D5), and MOD-125 M3's five for the \
         resume and the cancel of a stopped run (plan D1, D2), and MOD-164's six for the capture \
         step's memory write (plan D4) and two for `finish_run`'s usage tally (plan D5), and its \
         review round's two for a person-amended run entry (M1) and the evidence's own run (L4), \
         and MOD-150 M2's four for the link a close-out records or requires (plan D2, D3), and \
         MOD-150 M3's five for links to documents (plan D1-D8), and MOD-149's seven for \
         requirement keys, nesting, cross-owner refinement, coverage and the workspace delete's \
         detach (plan D2-D9), and MOD-125 M4's `workspace_live_runs` case (plan D4), and MOD-133 \
         M1's seven integration cases: the record `finish_run(Done)` writes and the ones it does \
         not, the lease, the settle, readiness and `repo.integrate` (plan D2, D4, D6, D7), and MOD-130 M1 T1's seeded local target (D2, P2), and MOD-130 M1 \
         T2's four for creating, editing and binding targets (P4-P6, P9), and MOD-130 M1 T3's \
         item target spec field (D11), and MOD-130 M1 T4's five for the levels, the Settings \
         default, retire and delete (D3, D5, D11, D14), and MOD-130 M2 T2's three for the run's \
         recorded target (D7, P7-P9), and MOD-133 M2's three for the landing state, the refused \
         waiting row and the retry (E1-E5), and MOD-130 M3 T1's driving-box case (D8, P6), and \
         MOD-130 M3 T2's three for the claim keyed on the driver with tags read on the target box \
         (D8, D9, P4), and MOD-133 M3's five for a pushed `pull_request` record: its settle, the \
         take that skips it, its dependents and the retry (plan D5), MOD-127 M1's four for the \
         workspace and item-kind attachment levels (D2, D3, D6), MOD-130 M4 T1's one for \
         the Runs read's target name and source (D7, P2), and MOD-127 M2 T3's six for the \
         MCP server registry and its attachments (D2-D4), and MOD-116 M1's `workspace_run_counts` \
         case (plan D3), and MOD-132 M2 T1's ten for a driven run's `run_collect` rows and its \
         stage rows (P1, P5, P6, P8-P10), and MOD-132 M2 T3's driven run's records from its \
         collect row (P9), and MOD-132 M2 R1's `pending_collects` of a run whose every row is home \
         (F2), and MOD-127 M3 T1's one for a binding's target kind (D1), and MOD-127 M3 T3's five \
         for the command registry and its attachments (D3, D5), and MOD-127 M3 T4's six for the \
         env-preset registry and its attachments (D4, D5), and MOD-127 M3 R1's one for the kind \
         order of bindings sharing an id, and MOD-166 M1 T1's one for an entry's empty freshness \
         (D1-D3), and MOD-166 M1 T2's fourteen for the freshness verbs, pins and stamps (D3, D4), and \
         MOD-166 M1 F1's four for the store review's fixes (D3-D5), and MOD-43 M1's two for a \
         machine's local target and the box choices (P1, P2, P4), and MOD-43 M3's liveness read (P4), and MOD-166 M2 T2's eight for the model's re-validation \
         verbs and a carried stamp (D3-D5, A2), and MOD-166 M2 R1a's two for an amend's \
         compare-and-set (D3, D5), and MOD-135 M1's five for the close-out row, the landed-work \
         law, the checklist and the accepted close-out (S1-S8), and MOD-166 M3 T1's four for a \
         person's facts and an entry's showings (D2, D3), and MOD-166 M3 R1a's one for a kept \
         pin (F1), and MOD-143 T1's three for the waiting run's slot, overlap and liveness and \
         a child run's parent link (S1, S3-S5), and MOD-143 T2's three for the stored subgraph \
         node, its refusals and its hold on a workspace's graph (S6), and MOD-143 T3's nine for \
         the store operations of the wait (S9, the T3 rows), and MOD-143 R1's one for \
         `create_phase`'s subgraph reference (F3), and MOD-44 M1 T1's three for the target \
         probe writer (P12), and MOD-44 R1's one for clearing probe state on locator edit (C-M1), \
         and MOD-118 M3 T1's three for the batch requirement mint (D1), \
         and MOD-131 M1 T1's four for remote boxes, the prober and the optional digest (P9), \
         and MOD-131 M1 F1's one for deleting a bound ssh target, \
         and MOD-131 M3 T3's three for a remote machine and its container (P37), \
         and MOD-145 T3's twenty for the repo law, the archive and the folder writes (P4), \
         and MOD-145 F1's three for `upsert_step_tree`'s `files_changed` and the folder writes' \
         preconditions (S-L3, S-L4), \
         and MOD-136 M1 T2's five for a coordinator turn's writer, its owner, its one live turn, \
         the readers that skip it and the workspace delete (S3-S5), \
         and MOD-136 M1 T3's one for a coordinator turn's listed permission request (S7, S8), \
         MOD-136 M3 T1's eight for the turns under their host's lease (S2, S3, S8) \
         and MOD-136 M4 T1's eight for the relay link and the coordinator groups (S1, S2, S9)"
    );
    assert_eq!(
        conformance::READ_CASES.len(),
        18,
        "milestone 9's four `ReadStore` additions, the upstream walk taking three cases (D96), \
         MOD-4 milestone 1's three for ANA-2 §8's mirrored reads (plan D12), MOD-38's five \
         requirement reads (plan D12), MOD-72's tool-call counts (plan D2), MOD-43 M2's \
         step tail, MOD-135 M1's close-out rows and checklists of the fixture (S1-S6), and \
         MOD-118 M1's batch coverage read against the walk (D2, D3)"
    );
    assert_eq!(
        conformance::WORKER_LOG_CASES.len(),
        5,
        "MOD-122 M2's five worker log cases (plan D1, D4, D7; blueprint F1, F2)"
    );
    assert_eq!(
        conformance::ACTIVITY_CASES.len(),
        13,
        "MOD-122 M3's twelve activity cases (plan D1-D4, D7; blueprint F1) and MOD-136 M1 T2's one \
         for a coordinator turn's events (S6)"
    );
    assert_eq!(
        conformance::INDEXER_LEASE_CASES.len(),
        15,
        "MOD-159 M1's eight indexer lease cases (plan D2, D3), review R1's lapsed-`Ours` and \
         single-release cases, and MOD-159 M3's five pass-request cases (plan D2-D4)"
    );
    assert_eq!(
        conformance::INDEX_CHANGES_CASES.len(),
        14,
        "MOD-159 M2's seven, MOD-112 M3's six and MOD-167 M1's one change-read cases"
    );
    assert_eq!(
        conformance::MEMORY_NEIGHBOUR_CASES.len(),
        8,
        "MOD-167 M2's eight neighbour-check cases (plan S1-S9)"
    );
    assert_eq!(
        conformance::ENROLLED_TARGET_CASES.len(),
        4,
        "MOD-47 M3 T1a's four enrolled target cases (they need a bound enrolled target, which only \
         a redeem creates, so none is in CASES)"
    );
}
