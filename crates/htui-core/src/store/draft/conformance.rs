//! The draft half of the store conformance suite (MOD-112 M5, plan D1-D8): the cases every
//! [`DraftStore`] shows, written against the demo fixture and no concrete store, as
//! `store::conformance`'s lists are. `MemStore` runs them in `htui-core`'s `draft_store` tests,
//! `PgStore` and `Writer` in `htui-store`'s.
//!
//! The fixture is an item run of `htui` `ANA-2` claimed by a fresh owner, with one `implement`
//! step: the step a session proposes from, fenced by `StepFence::Lease(owner)`. `ANA-2` and not
//! `FEAT-1`: the demo's `FEAT-1` has a live run (`RUN_4`), so `create_run` refuses a second one.

use core::future::Future;

use chrono::{TimeDelta, Utc};
use uuid::Uuid;

use crate::fixtures::ids;
use crate::model::draft::DRAFT_REASON_MAX;
use crate::model::{
    AcceptDraft, Claim, DRAFT_TITLE_MAX, DRAFTS_PER_RUN, Draft, DraftStatus, DraftSubject,
    GraphSnapshot, Isolation, ItemFilter, ItemId, ItemKindId, LinkEdge, LinkKind, NewDraft,
    NewItem, NewItemKind, NewRun, NewRunStep, ProjectId, PromptScope, RunId, RunMode, Scope,
    SnapshotGraph, SnapshotSettings, StepId, StepRole, WaitingDraft, WaitingSubject,
};
use crate::model::{
    AcceptedReconfirm, ChatRunSpec, CitationKind, CloseOutAccept, CloseOutFollowUps, DocumentId,
    DraftId, NewDocument, Status,
};
use crate::store::draft::draft_reason_refusal;
use crate::store::traits::reconfirm_saw_another_version;
use crate::store::{
    DraftStore, ReadStore, StepFence, StoreError, WorkerStore, WriteStore, draft_cap_reached,
    draft_decided, draft_needs_an_item_run, follow_up_has_no_kind, follow_up_of_another_item,
    item_kind_not_in_project,
};

/// The draft cases (MOD-112 M5 plan D1-D8), in run order. A name never changes.
///
/// A list of its own beside `store::conformance`'s, bound to `WriteStore + WorkerStore +
/// DraftStore`: [`DraftStore`] is a narrow trait only `MemStore`, `PgStore` and `Writer`
/// implement. Cases write, so [`run_all_drafts`] builds a fresh store per case.
pub const DRAFT_CASES: [&str; 13] = [
    "propose_draft_is_fenced_on_an_item_runs_step",
    "propose_draft_numbers_drafts_and_checks_kind_and_text",
    "propose_draft_caps_a_run_at_twenty",
    "run_drafts_answers_only_that_run",
    "a_pending_draft_reaches_no_item_read",
    "pending_drafts_lists_the_scope_with_slot_and_target",
    "accept_draft_mints_marks_and_links_in_one_write",
    "accept_draft_refuses_a_decided_draft_and_writes_nothing",
    "accept_draft_with_a_kind_of_another_project_writes_nothing",
    "reject_draft_records_who_and_why",
    "deleting_a_project_drops_its_drafts",
    "close_out_with_follow_ups_mints_the_accepted_with_the_close",
    "close_out_with_follow_ups_refusals_write_nothing",
];

/// Runs one [`DRAFT_CASES`] case by name against an already-loaded store. Every arm is boxed, as
/// `store::conformance::run_case`'s are (MOD-137).
///
/// # Panics
///
/// On the first failed assertion, naming the case, and on an unknown `name`.
pub async fn run_draft_case<S>(name: &str, store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    Box::pin(run_draft_case_inline(name, store)).await;
}

async fn run_draft_case_inline<S>(name: &str, store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    match name {
        "propose_draft_is_fenced_on_an_item_runs_step" => {
            Box::pin(propose_draft_is_fenced_on_an_item_runs_step(store)).await;
        }
        "propose_draft_numbers_drafts_and_checks_kind_and_text" => {
            Box::pin(propose_draft_numbers_drafts_and_checks_kind_and_text(store)).await;
        }
        "propose_draft_caps_a_run_at_twenty" => {
            Box::pin(propose_draft_caps_a_run_at_twenty(store)).await;
        }
        "run_drafts_answers_only_that_run" => {
            Box::pin(run_drafts_answers_only_that_run(store)).await;
        }
        "a_pending_draft_reaches_no_item_read" => {
            Box::pin(a_pending_draft_reaches_no_item_read(store)).await;
        }
        "pending_drafts_lists_the_scope_with_slot_and_target" => {
            Box::pin(pending_drafts_lists_the_scope_with_slot_and_target(store)).await;
        }
        "accept_draft_mints_marks_and_links_in_one_write" => {
            Box::pin(accept_draft_mints_marks_and_links_in_one_write(store)).await;
        }
        "accept_draft_refuses_a_decided_draft_and_writes_nothing" => {
            Box::pin(accept_draft_refuses_a_decided_draft_and_writes_nothing(
                store,
            ))
            .await;
        }
        "accept_draft_with_a_kind_of_another_project_writes_nothing" => {
            Box::pin(accept_draft_with_a_kind_of_another_project_writes_nothing(
                store,
            ))
            .await;
        }
        "reject_draft_records_who_and_why" => {
            Box::pin(reject_draft_records_who_and_why(store)).await;
        }
        "deleting_a_project_drops_its_drafts" => {
            Box::pin(deleting_a_project_drops_its_drafts(store)).await;
        }
        "close_out_with_follow_ups_mints_the_accepted_with_the_close" => {
            Box::pin(close_out_with_follow_ups_mints_the_accepted_with_the_close(
                store,
            ))
            .await;
        }
        "close_out_with_follow_ups_refusals_write_nothing" => {
            Box::pin(close_out_with_follow_ups_refusals_write_nothing(store)).await;
        }
        other => panic!("unknown draft case `{other}`; DRAFT_CASES and run_draft_case disagree"),
    }
}

/// Runs every case in [`DRAFT_CASES`], each against a store `make` produced fresh.
///
/// # Panics
///
/// On the first failed assertion, naming the case.
pub async fn run_all_drafts<S, F, Fut>(make: F)
where
    S: WriteStore + WorkerStore + DraftStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in DRAFT_CASES {
        run_draft_case(name, &make().await).await;
    }
}

// ------------------------------------------------------------------------------------------
// Fixture
// ------------------------------------------------------------------------------------------

/// A proposing step: its run, the step, and the fence its writes carry.
#[derive(Debug, Clone, Copy)]
pub(super) struct Proposer {
    pub(super) run: RunId,
    pub(super) step: StepId,
    pub(super) fence: StepFence,
}

/// The smallest snapshot `create_run` accepts: the `htui` FEAT graph, no phases.
fn snapshot() -> GraphSnapshot {
    GraphSnapshot {
        v: GraphSnapshot::V,
        graph: SnapshotGraph {
            id: ids::GRAPH_HTUI_FEAT,
            name: "feature".to_owned(),
            is_override: false,
            scope: None,
            revision: None,
        },
        topology: "sha256:draft-conformance".to_owned(),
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

/// A run of `item` in `project` with one `implement` step at `(0, 1, 0)`; claimed by a fresh
/// owner when `claim`, else left queued (lease `NULL`, so `StepFence::Unleased` writes).
pub(super) async fn proposer<S>(
    case: &str,
    store: &S,
    project: ProjectId,
    item: ItemId,
    claim: bool,
) -> Proposer
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let run = WriteStore::create_run(
        store,
        NewRun {
            id: RunId::new(),
            project_id: project,
            item_id: item,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: ids::USER,
            graph_snapshot: snapshot(),
            repo_scope: Vec::new(),
            queued_at: Utc::now(),
            batch_id: None,
            workspace_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        },
    )
    .await
    .expect(case)
    .id;
    let fence = if claim {
        let owner = Uuid::now_v7();
        assert_eq!(
            WriteStore::claim_run(
                store,
                run,
                ids::BOX,
                owner,
                Utc::now(),
                TimeDelta::minutes(5)
            )
            .await
            .expect(case),
            Claim::Admitted,
            "{case}: the fixture run is claimed"
        );
        StepFence::Lease(owner)
    } else {
        StepFence::Unleased
    };
    let step = WriteStore::create_step(
        store,
        NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "implement".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("opus".to_owned()),
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        },
    )
    .await
    .expect(case)
    .id;
    Proposer { run, step, fence }
}

/// The fixture: a claimed run of `htui` `ANA-2` and its step.
pub(super) async fn ana_2<S>(case: &str, store: &S) -> Proposer
where
    S: WriteStore + WorkerStore + DraftStore,
{
    proposer(case, store, ids::PROJECT_HTUI, ids::HTUI_ANA_2, true).await
}

/// A draft request from `by` targeting `project` with `kind`, titled `title`.
pub(super) fn new_draft(
    by: Proposer,
    project: ProjectId,
    kind: ItemKindId,
    title: &str,
) -> NewDraft {
    NewDraft {
        id: DraftId::new(),
        project_id: project,
        kind_id: kind,
        title: title.to_owned(),
        body: format!("why {title}"),
        step: by.step,
    }
}

/// A draft of `by` targeting `htui` `FEAT`, written.
pub(super) async fn proposed<S>(case: &str, store: &S, by: Proposer, title: &str) -> Draft
where
    S: WriteStore + WorkerStore + DraftStore,
{
    store
        .propose_draft(
            by.fence,
            new_draft(by, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, title),
        )
        .await
        .expect(case)
}

/// The item a person accepts: `title` in `project` of `kind`, by the fixture user.
fn new_item(project: ProjectId, kind: ItemKindId, title: &str) -> NewItem {
    NewItem {
        id: ItemId::new(),
        project_id: project,
        kind_id: kind,
        title: title.to_owned(),
        body: format!("edited {title}"),
        required_tags: Vec::new(),
        touched_paths: Vec::new(),
        priority: 0,
        step_graph_id: None,
        target_id: None,
        created_by: ids::USER,
        box_id: Some(ids::BOX),
    }
}

/// The key number the next mint of `kind` in `project` takes, consumed by minting one.
async fn next_key_number<S>(case: &str, store: &S, project: ProjectId, kind: ItemKindId) -> i32
where
    S: WriteStore + WorkerStore + DraftStore,
{
    WriteStore::mint_item(store, new_item(project, kind, "a probe of the key counter"))
        .await
        .expect(case)
        .key_number
}

/// A scope of exactly `projects`.
pub(super) fn scope(projects: &[ProjectId]) -> Scope {
    Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: projects.to_vec(),
    }
}

/// The item count of `htui` and `agy`.
async fn item_count<S>(case: &str, store: &S) -> usize
where
    S: WriteStore + WorkerStore + DraftStore,
{
    WorkerStore::items(
        store,
        &scope(&[ids::PROJECT_HTUI, ids::PROJECT_AGY]),
        &ItemFilter::default(),
    )
    .await
    .expect(case)
    .len()
}

/// Asserts `result` is a `Constraint` whose text is `expected`.
pub(super) fn assert_refused<T: core::fmt::Debug>(
    case: &str,
    result: crate::store::Result<T>,
    expected: &str,
    what: &str,
) {
    match result {
        Err(StoreError::Constraint(text)) => {
            assert_eq!(text, expected, "{case}: {what}: the refusal's text");
        }
        other => panic!("{case}: {what} is Constraint(`{expected}`), got {other:?}"),
    }
}

/// Asserts `result` is a `Constraint`, whatever its text.
pub(super) fn assert_constraint<T: core::fmt::Debug>(
    case: &str,
    result: crate::store::Result<T>,
    what: &str,
) {
    assert!(
        matches!(result, Err(StoreError::Constraint(_))),
        "{case}: {what} is Constraint, got {result:?}"
    );
}

// ------------------------------------------------------------------------------------------
// Cases
// ------------------------------------------------------------------------------------------

/// D5: the step and its fence first: another owner's lease and no lease are `Fenced`, a step
/// that does not exist is `NotFound run_step`, and a chat run's step (no item) is refused.
async fn propose_draft_is_fenced_on_an_item_runs_step<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "propose_draft_is_fenced_on_an_item_runs_step";
    let by = ana_2(CASE, store).await;
    for fence in [StepFence::Lease(Uuid::now_v7()), StepFence::Unleased] {
        let fenced = store
            .propose_draft(
                fence,
                new_draft(by, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "fenced"),
            )
            .await;
        assert!(
            matches!(fenced, Err(StoreError::Fenced { step }) if step == by.step),
            "{CASE}: {fence:?} on a leased run is Fenced, got {fenced:?}"
        );
    }
    let stray = Proposer {
        step: StepId::new(),
        ..by
    };
    let missing = store
        .propose_draft(
            by.fence,
            new_draft(stray, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "stray"),
        )
        .await;
    assert!(
        matches!(
            missing,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an unknown step is NotFound run_step, got {missing:?}"
    );

    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    WriteStore::start_chat_run(store, &chat).await.expect(CASE);
    let chat_by = Proposer {
        run: chat.run_id,
        step: chat.step_id,
        fence: StepFence::Unleased,
    };
    assert_refused(
        CASE,
        store
            .propose_draft(
                StepFence::Unleased,
                new_draft(chat_by, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "chat"),
            )
            .await,
        &draft_needs_an_item_run(),
        "a chat run's step",
    );
    assert!(
        store.run_drafts(by.run).await.expect(CASE).is_empty()
            && store.run_drafts(chat.run_id).await.expect(CASE).is_empty(),
        "{CASE}: no refused proposal wrote a draft"
    );
    let written = proposed(CASE, store, by, "a draft under the run's own lease").await;
    assert_eq!(
        written.run_id, by.run,
        "{CASE}: the draft is the step's run's"
    );
    assert_eq!(written.step_id, Some(by.step), "{CASE}: and names the step");
}

/// D2, D5: drafts number in order; the kind must be the target's; the title is trimmed and
/// capped, the body free of NUL; a refusal writes nothing.
async fn propose_draft_numbers_drafts_and_checks_kind_and_text<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "propose_draft_numbers_drafts_and_checks_kind_and_text";
    let by = ana_2(CASE, store).await;
    let first = proposed(CASE, store, by, "  the first draft \t").await;
    let second = proposed(CASE, store, by, "the second draft").await;
    assert_eq!(
        second.number,
        first.number + 1,
        "{CASE}: the second draft takes the next number"
    );
    assert_eq!(
        first.title, "the first draft",
        "{CASE}: the title is stored trimmed"
    );
    assert_eq!(
        first.status,
        DraftStatus::Pending,
        "{CASE}: a new draft is pending"
    );
    assert_eq!(
        (first.project_id, first.kind_id, first.body.as_str()),
        (
            ids::PROJECT_HTUI,
            Some(ids::KIND_HTUI_FEAT),
            "why   the first draft \t"
        ),
        "{CASE}: the target, kind and body are as proposed"
    );
    assert!(
        first.item_id.is_none()
            && first.decided_by.is_none()
            && first.decided_at.is_none()
            && first.reason.is_none(),
        "{CASE}: nothing is decided yet: {first:?}"
    );
    assert!(
        first.created_at <= second.created_at,
        "{CASE}: the store's clock stamps created_at in order"
    );
    assert_eq!(
        store.draft(first.id).await.expect(CASE),
        Some(first.clone()),
        "{CASE}: the draft reads back as written"
    );

    assert_refused(
        CASE,
        store
            .propose_draft(
                by.fence,
                new_draft(by, ids::PROJECT_HTUI, ids::KIND_AGY_FEAT, "agy's kind"),
            )
            .await,
        &item_kind_not_in_project(ids::KIND_AGY_FEAT, ids::PROJECT_HTUI),
        "a kind of agy for an htui target",
    );
    let blank = new_draft(by, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, " \t ");
    assert_constraint(
        CASE,
        store.propose_draft(by.fence, blank).await,
        "a blank title",
    );
    let mut nul = new_draft(by, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "a NUL body");
    nul.body = "before\0after".to_owned();
    assert_constraint(CASE, store.propose_draft(by.fence, nul).await, "a NUL body");
    let long = "x".repeat(DRAFT_TITLE_MAX + 1);
    assert_constraint(
        CASE,
        store
            .propose_draft(
                by.fence,
                new_draft(by, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, &long),
            )
            .await,
        "a 257-byte title",
    );
    let at_cap = "x".repeat(DRAFT_TITLE_MAX);
    let third = proposed(CASE, store, by, &at_cap).await;
    assert_eq!(
        third.number,
        second.number + 1,
        "{CASE}: a refusal consumed no number"
    );
    assert_eq!(
        store.run_drafts(by.run).await.expect(CASE),
        vec![first, second, third],
        "{CASE}: only the accepted proposals were written, by number"
    );
}

/// D5: a run proposes at most twenty drafts, of every status: a rejected one still counts.
async fn propose_draft_caps_a_run_at_twenty<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "propose_draft_caps_a_run_at_twenty";
    let by = ana_2(CASE, store).await;
    let mut written = Vec::new();
    for n in 0..DRAFTS_PER_RUN {
        written.push(proposed(CASE, store, by, &format!("draft {n}")).await);
    }
    assert_refused(
        CASE,
        store
            .propose_draft(
                by.fence,
                new_draft(by, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "one too many"),
            )
            .await,
        &draft_cap_reached(),
        "the twenty-first draft",
    );
    store
        .reject_draft(written[0].id, ids::USER, None)
        .await
        .expect(CASE);
    assert_refused(
        CASE,
        store
            .propose_draft(
                by.fence,
                new_draft(by, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "after a reject"),
            )
            .await,
        &draft_cap_reached(),
        "a draft after one of twenty was rejected",
    );
    assert_eq!(
        store.run_drafts(by.run).await.expect(CASE).len(),
        DRAFTS_PER_RUN,
        "{CASE}: the run holds exactly twenty"
    );
}

/// D8: a run's drafts are its own, by number, of every status.
async fn run_drafts_answers_only_that_run<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "run_drafts_answers_only_that_run";
    let a = ana_2(CASE, store).await;
    // A second live run of `ANA-2` is refused, so run B is `ANA-1`'s (its demo run is done).
    let b = proposer(CASE, store, ids::PROJECT_HTUI, ids::HTUI_ANA_1, false).await;
    let a1 = proposed(CASE, store, a, "a's first").await;
    let b1 = proposed(CASE, store, b, "b's first").await;
    let a2 = proposed(CASE, store, a, "a's second").await;
    let rejected = store
        .reject_draft(a2.id, ids::USER, Some("not now".to_owned()))
        .await
        .expect(CASE);
    assert_eq!(
        store.run_drafts(a.run).await.expect(CASE),
        vec![a1, rejected],
        "{CASE}: run A lists its two, the rejected one too, by number"
    );
    assert_eq!(
        store.run_drafts(b.run).await.expect(CASE),
        vec![b1],
        "{CASE}: run B lists its one"
    );
    assert!(
        store.run_drafts(RunId::new()).await.expect(CASE).is_empty(),
        "{CASE}: an unknown run lists none"
    );
}

/// D8: a pending draft is not an item: no item read, text match or waiting candidate changes
/// when one is written, nor the proposing item's own reads (`ANA-2`'s upstream summaries, links,
/// notes, row and runs), the item a draft would reach first (review R1 L2).
async fn a_pending_draft_reaches_no_item_read<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "a_pending_draft_reaches_no_item_read";
    const TITLE: &str = "zz-draft-only";
    let by = ana_2(CASE, store).await;
    let reach = scope(&[ids::PROJECT_HTUI, ids::PROJECT_AGY]);
    let prompt = PromptScope {
        workspace: None,
        project: ids::PROJECT_HTUI,
    };
    let projects = [ids::PROJECT_HTUI, ids::PROJECT_AGY];
    let reads = || async {
        (
            WorkerStore::items(store, &reach, &ItemFilter::default())
                .await
                .expect(CASE),
            WorkerStore::item_text_matches(store, &projects, TITLE)
                .await
                .expect(CASE),
            ReadStore::waiting_candidates(store, &reach)
                .await
                .expect(CASE),
            WorkerStore::upstream_summaries(store, ids::HTUI_ANA_2, 2, &prompt)
                .await
                .expect(CASE),
            WorkerStore::links(store, ids::HTUI_ANA_2, 2)
                .await
                .expect(CASE),
            WorkerStore::notes(store, ids::HTUI_ANA_2)
                .await
                .expect(CASE),
            WorkerStore::item(store, ids::HTUI_ANA_2).await.expect(CASE),
            WorkerStore::runs(store, ids::HTUI_ANA_2).await.expect(CASE),
        )
    };
    let before = reads().await;
    assert!(before.1.is_empty(), "{CASE}: no item holds the title yet");
    let draft = store
        .propose_draft(
            by.fence,
            NewDraft {
                body: format!("{TITLE} body"),
                ..new_draft(by, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, TITLE)
            },
        )
        .await
        .expect(CASE);
    assert_eq!(
        draft.status,
        DraftStatus::Pending,
        "{CASE}: the draft is pending"
    );
    let after = reads().await;
    assert_eq!(after.0, before.0, "{CASE}: items lists no draft");
    assert_eq!(
        after.1, before.1,
        "{CASE}: item_text_matches finds no draft"
    );
    assert_eq!(
        after.2, before.2,
        "{CASE}: waiting_candidates holds no draft"
    );
    assert_eq!(
        after.3, before.3,
        "{CASE}: upstream_summaries reaches no draft"
    );
    assert_eq!(
        after.4, before.4,
        "{CASE}: the proposing item links to no draft"
    );
    assert_eq!(after.5, before.5, "{CASE}: its notes hold no draft");
    assert_eq!(after.6, before.6, "{CASE}: its row is unchanged");
    assert_eq!(after.7, before.7, "{CASE}: its runs are unchanged");
}

/// D11: a pending draft with a step is listed under its proposing item's project, with the
/// proposing slot and the target, in `(created_at, number)` order; a decided one is not.
async fn pending_drafts_lists_the_scope_with_slot_and_target<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "pending_drafts_lists_the_scope_with_slot_and_target";
    let by = ana_2(CASE, store).await;
    let to_agy = store
        .propose_draft(
            by.fence,
            new_draft(by, ids::PROJECT_AGY, ids::KIND_AGY_FIX, "fix agy"),
        )
        .await
        .expect(CASE);
    let to_htui = proposed(CASE, store, by, "more htui").await;
    let rejected = proposed(CASE, store, by, "rejected").await;
    store
        .reject_draft(rejected.id, ids::USER, None)
        .await
        .expect(CASE);

    let run = WorkerStore::run(store, by.run)
        .await
        .expect(CASE)
        .expect(CASE);
    let item = WorkerStore::item(store, ids::HTUI_ANA_2)
        .await
        .expect(CASE)
        .expect(CASE);
    let slug = |project: ProjectId| async move {
        WorkerStore::project(store, project)
            .await
            .expect(CASE)
            .expect(CASE)
            .slug
    };
    let row = |draft: &Draft, target_slug: String, kind_prefix: &str| WaitingDraft {
        proposer: WaitingSubject::Item {
            item: item.id,
            item_key: item.key.clone(),
            key_prefix: item.key_prefix.clone(),
            key_number: item.key_number,
        },
        project: item.project_id,
        run_id: by.run,
        run_queued_at: run.queued_at,
        step_id: by.step,
        step_position: 0,
        step_attempt: 1,
        step_fanout_index: 0,
        step_fanned: false,
        phase_name: "implement".to_owned(),
        draft: draft.reference(),
        target_slug,
        kind_prefix: Some(kind_prefix.to_owned()),
        title: draft.title.clone(),
        created_at: draft.created_at,
        subject: DraftSubject::Item,
    };
    let mut expected = vec![
        row(&to_agy, slug(ids::PROJECT_AGY).await, "FIX"),
        row(&to_htui, slug(ids::PROJECT_HTUI).await, "FEAT"),
    ];
    WaitingDraft::sort_canonical(&mut expected);
    assert_eq!(
        store
            .pending_drafts(&scope(&[ids::PROJECT_HTUI]))
            .await
            .expect(CASE),
        expected,
        "{CASE}: the two pending drafts of htui's ANA-2, whatever their target; not the \
         rejected one"
    );
    assert_eq!(
        expected
            .iter()
            .map(|row| row.draft.number)
            .collect::<Vec<_>>(),
        vec![to_agy.number, to_htui.number],
        "{CASE}: in (created_at, number) order"
    );
    assert!(
        store
            .pending_drafts(&scope(&[ids::PROJECT_AGY, ids::PROJECT_VULKAN]))
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: a scope without htui lists none, though one draft targets agy"
    );
}

/// D6: an acceptance mints the person's edited item, marks the draft accepted with the item,
/// the decider and the time, and links the item to the proposing item as a person's link.
async fn accept_draft_mints_marks_and_links_in_one_write<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "accept_draft_mints_marks_and_links_in_one_write";
    let by = ana_2(CASE, store).await;
    let draft = proposed(CASE, store, by, "as proposed").await;
    let edited = new_item(ids::PROJECT_AGY, ids::KIND_AGY_FIX, "as edited");
    let accepted = store
        .accept_draft(AcceptDraft {
            draft: draft.id,
            item: edited.clone(),
        })
        .await
        .expect(CASE);

    let item = &accepted.item;
    assert_eq!(item.id, edited.id, "{CASE}: the person's id is minted");
    assert_eq!(
        (
            item.project_id,
            item.kind_id,
            item.title.as_str(),
            item.body.as_str()
        ),
        (
            ids::PROJECT_AGY,
            ids::KIND_AGY_FIX,
            "as edited",
            "edited as edited"
        ),
        "{CASE}: the item has the edited fields"
    );
    assert_eq!(
        item.key,
        format!("FIX-{}", item.key_number),
        "{CASE}: an agy FIX key"
    );
    assert_eq!(
        WorkerStore::item(store, item.id)
            .await
            .expect(CASE)
            .as_ref(),
        Some(item),
        "{CASE}: the item is stored"
    );

    let marked = &accepted.draft;
    assert_eq!(
        marked.id, draft.id,
        "{CASE}: the draft answered is the one accepted"
    );
    assert_eq!(
        marked.status,
        DraftStatus::Accepted,
        "{CASE}: it is accepted"
    );
    assert_eq!(marked.item_id, Some(item.id), "{CASE}: with the item");
    assert_eq!(
        marked.decided_by,
        Some(ids::USER),
        "{CASE}: by the item's author"
    );
    assert!(marked.decided_at.is_some(), "{CASE}: at a time");
    assert_eq!(marked.reason, None, "{CASE}: an acceptance has no reason");
    assert_eq!(
        (marked.title.as_str(), marked.project_id),
        (draft.title.as_str(), draft.project_id),
        "{CASE}: the draft keeps what was proposed"
    );
    assert_eq!(
        store.draft(draft.id).await.expect(CASE).as_ref(),
        Some(marked),
        "{CASE}: the mark is stored"
    );
    assert_eq!(
        store.draft_of_item(item.id).await.expect(CASE).as_ref(),
        Some(marked),
        "{CASE}: draft_of_item names it"
    );
    assert_eq!(
        store.draft_of_item(ids::HTUI_FEAT_2).await.expect(CASE),
        None,
        "{CASE}: an item no draft minted has none"
    );

    let origin = accepted.origin.as_ref().expect(CASE);
    assert_eq!(
        (
            origin.from_item_id,
            origin.to_item_id,
            origin.kind,
            origin.proposed_by_step_id,
            origin.deleted_at
        ),
        (item.id, ids::HTUI_ANA_2, LinkKind::Origin, None, None),
        "{CASE}: new --origin--> ANA-2, a person's live link"
    );
    let graph = WorkerStore::links(store, item.id, 1).await.expect(CASE);
    assert!(
        graph.edges.contains(&LinkEdge {
            from_item_id: item.id,
            to_item_id: ids::HTUI_ANA_2,
            kind: LinkKind::Origin,
        }),
        "{CASE}: links lists the origin edge: {:?}",
        graph.edges
    );
    assert!(
        store
            .pending_drafts(&scope(&[ids::PROJECT_HTUI, ids::PROJECT_AGY]))
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: an accepted draft leaves the waiting list"
    );
}

/// D6: a decided draft is not accepted again, and a refused acceptance mints nothing and
/// consumes no key number.
async fn accept_draft_refuses_a_decided_draft_and_writes_nothing<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "accept_draft_refuses_a_decided_draft_and_writes_nothing";
    let by = ana_2(CASE, store).await;
    let draft = proposed(CASE, store, by, "accepted once").await;
    let first = store
        .accept_draft(AcceptDraft {
            draft: draft.id,
            item: new_item(ids::PROJECT_AGY, ids::KIND_AGY_FIX, "the first"),
        })
        .await
        .expect(CASE);
    let rejected = proposed(CASE, store, by, "rejected first").await;
    let rejected = store
        .reject_draft(rejected.id, ids::USER, None)
        .await
        .expect(CASE);
    let count = item_count(CASE, store).await;

    assert_refused(
        CASE,
        store
            .accept_draft(AcceptDraft {
                draft: draft.id,
                item: new_item(ids::PROJECT_AGY, ids::KIND_AGY_FIX, "again"),
            })
            .await,
        &draft_decided(draft.reference(), DraftStatus::Accepted),
        "a second acceptance",
    );
    assert_refused(
        CASE,
        store
            .accept_draft(AcceptDraft {
                draft: rejected.id,
                item: new_item(ids::PROJECT_AGY, ids::KIND_AGY_FIX, "after reject"),
            })
            .await,
        &draft_decided(rejected.reference(), DraftStatus::Rejected),
        "an acceptance after a rejection",
    );
    let missing = store
        .accept_draft(AcceptDraft {
            draft: DraftId::new(),
            item: new_item(ids::PROJECT_AGY, ids::KIND_AGY_FIX, "of nothing"),
        })
        .await;
    assert!(
        matches!(
            missing,
            Err(StoreError::NotFound {
                entity: "item_draft",
                ..
            })
        ),
        "{CASE}: an unknown draft is NotFound item_draft, got {missing:?}"
    );

    assert_eq!(
        item_count(CASE, store).await,
        count,
        "{CASE}: no refused acceptance minted an item"
    );
    assert_eq!(
        next_key_number(CASE, store, ids::PROJECT_AGY, ids::KIND_AGY_FIX).await,
        first.item.key_number + 1,
        "{CASE}: no refused acceptance consumed a key number"
    );
    assert_eq!(
        store.draft(rejected.id).await.expect(CASE),
        Some(rejected),
        "{CASE}: the rejected draft is untouched"
    );
    assert_eq!(
        store.draft(draft.id).await.expect(CASE),
        Some(first.draft),
        "{CASE}: the accepted draft is untouched"
    );
}

/// D6: an acceptance whose kind is another project's is refused before the mint: the draft
/// stays pending and the key counter does not move.
async fn accept_draft_with_a_kind_of_another_project_writes_nothing<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "accept_draft_with_a_kind_of_another_project_writes_nothing";
    let by = ana_2(CASE, store).await;
    let draft = proposed(CASE, store, by, "kind mismatch").await;
    let agy_feat = next_key_number(CASE, store, ids::PROJECT_AGY, ids::KIND_AGY_FEAT).await;
    let htui_feat = next_key_number(CASE, store, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT).await;
    let count = item_count(CASE, store).await;
    assert_refused(
        CASE,
        store
            .accept_draft(AcceptDraft {
                draft: draft.id,
                item: new_item(ids::PROJECT_AGY, ids::KIND_HTUI_FEAT, "htui's kind in agy"),
            })
            .await,
        &item_kind_not_in_project(ids::KIND_HTUI_FEAT, ids::PROJECT_AGY),
        "an htui kind for an agy item",
    );
    assert_eq!(
        store.draft(draft.id).await.expect(CASE),
        Some(draft.clone()),
        "{CASE}: the draft is still pending, unchanged"
    );
    assert_eq!(
        item_count(CASE, store).await,
        count,
        "{CASE}: no item was minted"
    );
    assert_eq!(
        next_key_number(CASE, store, ids::PROJECT_AGY, ids::KIND_AGY_FEAT).await,
        agy_feat + 1,
        "{CASE}: agy's FEAT counter did not move"
    );
    assert_eq!(
        next_key_number(CASE, store, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT).await,
        htui_feat + 1,
        "{CASE}: nor did htui's"
    );
    assert_eq!(
        store
            .pending_drafts(&scope(&[ids::PROJECT_HTUI]))
            .await
            .expect(CASE)
            .iter()
            .map(|row| row.draft.id)
            .collect::<Vec<_>>(),
        vec![draft.id],
        "{CASE}: it is still waiting"
    );
}

/// D7: a rejection records who, when and why (trimmed; blank is none), is refused a second
/// time, and leaves the draft in its run's listing.
async fn reject_draft_records_who_and_why<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "reject_draft_records_who_and_why";
    let by = ana_2(CASE, store).await;
    let draft = proposed(CASE, store, by, "too broad").await;
    let rejected = store
        .reject_draft(draft.id, ids::USER, Some("  split it first \n".to_owned()))
        .await
        .expect(CASE);
    assert_eq!(
        rejected.status,
        DraftStatus::Rejected,
        "{CASE}: it is rejected"
    );
    assert_eq!(
        rejected.decided_by,
        Some(ids::USER),
        "{CASE}: by the person"
    );
    assert!(rejected.decided_at.is_some(), "{CASE}: at a time");
    assert_eq!(
        rejected.reason.as_deref(),
        Some("split it first"),
        "{CASE}: the reason is trimmed"
    );
    assert_eq!(rejected.item_id, None, "{CASE}: a rejection mints nothing");
    assert_refused(
        CASE,
        store
            .reject_draft(draft.id, ids::USER, Some("again".to_owned()))
            .await,
        &draft_decided(draft.reference(), DraftStatus::Rejected),
        "a second rejection",
    );
    assert_eq!(
        store.draft(draft.id).await.expect(CASE),
        Some(rejected.clone()),
        "{CASE}: draft answers the rejection"
    );

    let blank = proposed(CASE, store, by, "blank reason").await;
    let blank = store
        .reject_draft(blank.id, ids::USER, Some(" \t ".to_owned()))
        .await
        .expect(CASE);
    assert_eq!(blank.reason, None, "{CASE}: a blank reason is none");
    let silent = proposed(CASE, store, by, "no reason").await;
    let silent = store
        .reject_draft(silent.id, ids::USER, None)
        .await
        .expect(CASE);
    assert_eq!(silent.reason, None, "{CASE}: no reason is none");
    assert_eq!(
        store.run_drafts(by.run).await.expect(CASE),
        vec![rejected, blank, silent],
        "{CASE}: the run still lists its rejected drafts"
    );

    // Review R1 L6: a reason is capped, judged trimmed; an over-long one writes nothing.
    let long = proposed(CASE, store, by, "long reason").await;
    let over = "x".repeat(DRAFT_REASON_MAX + 1);
    assert_refused(
        CASE,
        store
            .reject_draft(long.id, ids::USER, Some(over.clone()))
            .await,
        &draft_reason_refusal(&over).expect("over the cap"),
        "a reason over the cap",
    );
    assert_eq!(
        store.draft(long.id).await.expect(CASE),
        Some(long.clone()),
        "{CASE}: a refused rejection leaves the draft pending"
    );
    let at_cap = store
        .reject_draft(
            long.id,
            ids::USER,
            Some(format!(" {} ", "x".repeat(DRAFT_REASON_MAX))),
        )
        .await
        .expect(CASE);
    assert_eq!(
        at_cap.reason.as_deref().map(str::len),
        Some(DRAFT_REASON_MAX),
        "{CASE}: a reason at the cap once trimmed is kept"
    );

    let missing = store.reject_draft(DraftId::new(), ids::USER, None).await;
    assert!(
        matches!(
            missing,
            Err(StoreError::NotFound {
                entity: "item_draft",
                ..
            })
        ),
        "{CASE}: an unknown draft is NotFound item_draft, got {missing:?}"
    );
    assert_eq!(
        store.draft(DraftId::new()).await.expect(CASE),
        None,
        "{CASE}: draft answers none for an unknown id"
    );
}

/// D1's cascades: a draft goes with its target project and with its run's project; a deleted
/// kind leaves the draft with none.
async fn deleting_a_project_drops_its_drafts<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "deleting_a_project_drops_its_drafts";
    let by = ana_2(CASE, store).await;
    let to_agy = store
        .propose_draft(
            by.fence,
            new_draft(by, ids::PROJECT_AGY, ids::KIND_AGY_FEAT, "for agy"),
        )
        .await
        .expect(CASE);
    let spec = WriteStore::create_item_kind(
        store,
        NewItemKind {
            id: ItemKindId::new(),
            project_id: ids::PROJECT_HTUI,
            prefix: "SPEC".to_owned(),
            name: "specification".to_owned(),
            description: String::new(),
            default_graph_id: ids::GRAPH_HTUI_ANA,
            position: 9,
        },
    )
    .await
    .expect(CASE);
    let to_spec = store
        .propose_draft(
            by.fence,
            new_draft(by, ids::PROJECT_HTUI, spec.id, "a spec"),
        )
        .await
        .expect(CASE);
    let from_agy = proposer(CASE, store, ids::PROJECT_AGY, ids::AGY_FEAT_1, false).await;
    let of_agy_run = proposed(CASE, store, from_agy, "from an agy run").await;

    WriteStore::delete_item_kind(store, spec.id)
        .await
        .expect(CASE);
    let kindless = store.draft(to_spec.id).await.expect(CASE).expect(CASE);
    assert_eq!(
        kindless.kind_id, None,
        "{CASE}: a deleted kind leaves the draft none"
    );
    assert_eq!(
        kindless,
        Draft {
            kind_id: None,
            ..to_spec.clone()
        },
        "{CASE}: and nothing else moves"
    );
    let waiting = store
        .pending_drafts(&scope(&[ids::PROJECT_HTUI]))
        .await
        .expect(CASE);
    assert_eq!(
        waiting
            .iter()
            .find(|row| row.draft.id == to_spec.id)
            .map(|row| row.kind_prefix.clone()),
        Some(None),
        "{CASE}: its waiting row has no kind prefix"
    );

    WriteStore::delete_project(store, ids::PROJECT_AGY)
        .await
        .expect(CASE);
    assert_eq!(
        store.run_drafts(by.run).await.expect(CASE),
        vec![kindless],
        "{CASE}: the draft targeting agy went with agy"
    );
    assert_eq!(
        store.draft(to_agy.id).await.expect(CASE),
        None,
        "{CASE}: it is gone"
    );
    assert_eq!(
        store.draft(of_agy_run.id).await.expect(CASE),
        None,
        "{CASE}: a draft of an agy run went with its run"
    );
    assert!(
        store.run_drafts(from_agy.run).await.expect(CASE).is_empty(),
        "{CASE}: the agy run lists none"
    );
}

// ------------------------------------------------------------------------------------------
// MOD-135 M3: follow-ups accepted on the close-out checklist
// ------------------------------------------------------------------------------------------

/// The proposing step of `htui` `ANA-1`'s done run (`RUN_3`), which holds no lease. `ANA-1` is
/// the demo's finished, landed item with no live run: no case creates a run on it, which would
/// stop it being finished.
const ANA_1: Proposer = Proposer {
    run: ids::RUN_3,
    step: ids::STEP_R3_RESEARCH_A,
    fence: StepFence::Unleased,
};

/// `ANA-1`'s close-out, as its checklist proposes it, re-confirming its suspect `addresses`
/// citation of ENT-1 at `version` (`None`: the version the checklist shows), and that version.
async fn ana_1_accept<S>(case: &str, store: &S, version: Option<i32>) -> (CloseOutAccept, i32)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    let list = WorkerStore::close_out_checklist(store, ids::HTUI_ANA_1)
        .await
        .expect(case);
    let seen = list
        .suspect
        .iter()
        .find(|row| row.requirement.id == ids::REQ_ENT_1 && row.kind == CitationKind::Addresses)
        .unwrap_or_else(|| panic!("{case}: ANA-1's checklist shows ENT-1 suspect"))
        .requirement
        .version;
    (
        CloseOutAccept {
            resolution: list.proposed,
            names: None,
            reconfirm: vec![AcceptedReconfirm {
                requirement: ids::REQ_ENT_1,
                kind: CitationKind::Addresses,
                version: version.unwrap_or(seen),
            }],
        },
        seen,
    )
}

/// A `summary` document of `ANA-1` by the fixture user.
fn ana_1_summary() -> NewDocument {
    NewDocument {
        id: DocumentId::new(),
        item_id: ids::HTUI_ANA_1,
        kind: "summary".to_owned(),
        title: "summary of ANA-1".to_owned(),
        body: String::new(),
        produced_by_step_id: None,
        created_by: ids::USER,
        created_at: Utc::now(),
    }
}

/// The fixture user's follow-ups from the fixture box, each draft minted as the paired id.
fn follow_ups(accepted: impl IntoIterator<Item = (DraftId, ItemId)>) -> CloseOutFollowUps {
    CloseOutFollowUps {
        accepted: accepted.into_iter().collect(),
        decided_by: ids::USER,
        box_id: Some(ids::BOX),
    }
}

/// Whether ENT-1's `addresses` citation by `ANA-1` is suspect.
async fn ent_1_suspect<S>(case: &str, store: &S) -> bool
where
    S: WriteStore + WorkerStore + DraftStore,
{
    WorkerStore::item_requirements(store, ids::HTUI_ANA_1)
        .await
        .expect(case)
        .iter()
        .find(|row| row.requirement.id == ids::REQ_ENT_1 && row.kind == CitationKind::Addresses)
        .unwrap_or_else(|| panic!("{case}: ANA-1 cites ENT-1"))
        .suspect
}

/// The number of `summary` documents of `ANA-1`.
async fn ana_1_summaries<S>(case: &str, store: &S) -> usize
where
    S: WriteStore + WorkerStore + DraftStore,
{
    WorkerStore::documents(store, ids::HTUI_ANA_1)
        .await
        .expect(case)
        .iter()
        .filter(|head| head.kind == "summary")
        .count()
}

/// `ANA-1`'s status.
async fn ana_1_status<S>(case: &str, store: &S) -> Status
where
    S: WriteStore + WorkerStore + DraftStore,
{
    WorkerStore::item(store, ids::HTUI_ANA_1)
        .await
        .expect(case)
        .expect(case)
        .status
}

/// MOD-135 M3 D2, D3: the accepted follow-up is minted as proposed, marked, and linked to the
/// closing item in the close-out's write; the one left stays pending on the waiting list.
async fn close_out_with_follow_ups_mints_the_accepted_with_the_close<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "close_out_with_follow_ups_mints_the_accepted_with_the_close";
    let a = proposed(CASE, store, ANA_1, "follow-up a").await;
    let b = proposed(CASE, store, ANA_1, "follow-up b").await;
    let (accept, _) = ana_1_accept(CASE, store, None).await;
    assert!(
        ent_1_suspect(CASE, store).await,
        "{CASE}: ENT-1 starts suspect"
    );
    let summary = ana_1_summary();
    let new_id = ItemId::new();
    let written = store
        .close_out_with_follow_ups(
            ids::HTUI_ANA_1,
            &accept,
            &follow_ups([(a.id, new_id)]),
            summary.clone(),
            &[],
        )
        .await
        .expect(CASE);

    assert_eq!(
        ana_1_status(CASE, store).await,
        Status::Closed,
        "{CASE}: ANA-1 is closed"
    );
    assert_eq!(
        (
            written.summary.id,
            written.summary.item_id,
            written.summary.kind.as_str()
        ),
        (summary.id, ids::HTUI_ANA_1, "summary"),
        "{CASE}: the answer's summary is the new summary document"
    );

    assert_eq!(
        written.follow_ups.len(),
        1,
        "{CASE}: one follow-up was accepted"
    );
    let accepted = &written.follow_ups[0];
    let item = &accepted.item;
    assert_eq!(item.id, new_id, "{CASE}: the caller's id is minted");
    assert_eq!(
        (
            item.project_id,
            item.kind_id,
            item.title.as_str(),
            item.body.as_str(),
            item.priority,
            item.created_by
        ),
        (
            a.project_id,
            a.kind_id.expect(CASE),
            a.title.as_str(),
            a.body.as_str(),
            0,
            ids::USER
        ),
        "{CASE}: the item is the draft as proposed, by the person"
    );
    assert_eq!(
        (
            item.required_tags.is_empty(),
            item.touched_paths.is_empty(),
            item.step_graph_id,
            item.target_id
        ),
        (true, true, None, None),
        "{CASE}: no tags, no paths, the kind's default graph, no target"
    );
    assert_eq!(
        WorkerStore::item(store, new_id).await.expect(CASE).as_ref(),
        Some(item),
        "{CASE}: the item is stored"
    );

    let marked = store.draft(a.id).await.expect(CASE).expect(CASE);
    assert_eq!(
        (marked.status, marked.item_id, marked.decided_by),
        (DraftStatus::Accepted, Some(new_id), Some(ids::USER)),
        "{CASE}: draft a is accepted, with the item, by the person"
    );
    assert!(marked.decided_at.is_some(), "{CASE}: at a time");
    assert_eq!(
        accepted.draft, marked,
        "{CASE}: the answer's mark is stored"
    );

    let origin = accepted.origin.as_ref().expect(CASE);
    assert_eq!(
        (
            origin.from_item_id,
            origin.to_item_id,
            origin.kind,
            origin.proposed_by_step_id,
            origin.deleted_at
        ),
        (new_id, ids::HTUI_ANA_1, LinkKind::Origin, None, None),
        "{CASE}: new --origin--> ANA-1, a person's live link"
    );
    assert!(
        WorkerStore::links(store, new_id, 1)
            .await
            .expect(CASE)
            .edges
            .contains(&LinkEdge {
                from_item_id: new_id,
                to_item_id: ids::HTUI_ANA_1,
                kind: LinkKind::Origin,
            }),
        "{CASE}: links lists the origin edge"
    );

    assert_eq!(
        store.draft(b.id).await.expect(CASE),
        Some(b.clone()),
        "{CASE}: draft b is still pending, unchanged"
    );
    assert_eq!(
        store
            .pending_drafts(&scope(&[ids::PROJECT_HTUI]))
            .await
            .expect(CASE)
            .iter()
            .map(|row| row.draft.id)
            .collect::<Vec<_>>(),
        vec![b.id],
        "{CASE}: the waiting list still lists b, though ANA-1 is closed"
    );
    assert!(
        !ent_1_suspect(CASE, store).await,
        "{CASE}: ENT-1 is re-confirmed in the same write"
    );
}

/// MOD-135 M3 D4: every refusal of a close-out with follow-ups writes nothing (no close, no
/// summary, no re-stamp, no mark, no key number); follow-ups are decided before the close-out's
/// own guards; an empty map closes as `close_out_accepted` does.
async fn close_out_with_follow_ups_refusals_write_nothing<S>(store: &S)
where
    S: WriteStore + WorkerStore + DraftStore,
{
    const CASE: &str = "close_out_with_follow_ups_refusals_write_nothing";
    let ok = proposed(CASE, store, ANA_1, "a good follow-up").await;
    let rejected = proposed(CASE, store, ANA_1, "a rejected follow-up").await;
    let rejected = store
        .reject_draft(rejected.id, ids::USER, None)
        .await
        .expect(CASE);
    let other = ana_2(CASE, store).await;
    let theirs = proposed(CASE, store, other, "ANA-2's follow-up").await;
    let gone = WriteStore::create_item_kind(
        store,
        NewItemKind {
            id: ItemKindId::new(),
            project_id: ids::PROJECT_HTUI,
            prefix: "GONE".to_owned(),
            name: "deleted kind".to_owned(),
            description: String::new(),
            default_graph_id: ids::GRAPH_HTUI_ANA,
            position: 9,
        },
    )
    .await
    .expect(CASE);
    let kindless = store
        .propose_draft(
            ANA_1.fence,
            new_draft(ANA_1, ids::PROJECT_HTUI, gone.id, "a kindless follow-up"),
        )
        .await
        .expect(CASE);
    WriteStore::delete_item_kind(store, gone.id)
        .await
        .expect(CASE);
    let kindless = store.draft(kindless.id).await.expect(CASE).expect(CASE);
    assert_eq!(kindless.kind_id, None, "{CASE}: the kind delete left none");

    let (good, version) = ana_1_accept(CASE, store, None).await;
    let (stale, _) = ana_1_accept(CASE, store, Some(version - 1)).await;
    let key = WorkerStore::item_requirements(store, ids::HTUI_ANA_1)
        .await
        .expect(CASE)
        .into_iter()
        .find(|row| row.requirement.id == ids::REQ_ENT_1)
        .expect(CASE)
        .requirement
        .key;
    let drafts = [&ok, &rejected, &theirs, &kindless];
    let summaries = ana_1_summaries(CASE, store).await;
    let count = item_count(CASE, store).await;
    let feat = next_key_number(CASE, store, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT).await;

    let unknown = DraftId::new();
    let calls: [(&CloseOutAccept, Vec<DraftId>, &str); 6] = [
        (&good, vec![ok.id, unknown], "an unknown draft"),
        (&good, vec![ok.id, rejected.id], "a rejected draft"),
        (&good, vec![ok.id, theirs.id], "a draft of another item"),
        (
            &good,
            vec![ok.id, kindless.id],
            "a draft whose kind was deleted",
        ),
        (&stale, vec![ok.id], "a stale re-confirmation"),
        (
            &stale,
            vec![ok.id, rejected.id],
            "a rejected draft and a stale re-confirmation",
        ),
    ];
    for (accept, accepted, why) in calls {
        let outcome = store
            .close_out_with_follow_ups(
                ids::HTUI_ANA_1,
                accept,
                &follow_ups(accepted.into_iter().map(|draft| (draft, ItemId::new()))),
                ana_1_summary(),
                &[],
            )
            .await;
        match why {
            "an unknown draft" => assert!(
                matches!(
                    &outcome,
                    Err(StoreError::NotFound {
                        entity: "item_draft",
                        id,
                    }) if *id == unknown.to_string()
                ),
                "{CASE}: {why} is NotFound item_draft, got {outcome:?}"
            ),
            "a rejected draft" | "a rejected draft and a stale re-confirmation" => assert_refused(
                CASE,
                outcome,
                &draft_decided(rejected.reference(), DraftStatus::Rejected),
                why,
            ),
            "a draft of another item" => assert_refused(
                CASE,
                outcome,
                &follow_up_of_another_item(theirs.reference(), ids::HTUI_ANA_1),
                why,
            ),
            "a draft whose kind was deleted" => assert_refused(
                CASE,
                outcome,
                &follow_up_has_no_kind(kindless.reference()),
                why,
            ),
            _ => assert_refused(
                CASE,
                outcome,
                &reconfirm_saw_another_version(&key, CitationKind::Addresses, version - 1, version),
                why,
            ),
        }
        assert_eq!(
            ana_1_status(CASE, store).await,
            Status::Open,
            "{CASE}: {why} leaves ANA-1 open"
        );
        assert_eq!(
            ana_1_summaries(CASE, store).await,
            summaries,
            "{CASE}: {why} writes no summary"
        );
        assert!(
            ent_1_suspect(CASE, store).await,
            "{CASE}: {why} re-stamps nothing"
        );
        for draft in drafts {
            assert_eq!(
                store.draft(draft.id).await.expect(CASE).as_ref(),
                Some(draft),
                "{CASE}: {why} leaves {} as it was",
                draft.reference()
            );
        }
        assert_eq!(
            item_count(CASE, store).await,
            count + 1,
            "{CASE}: {why} mints no item (the one more is the key probe)"
        );
    }
    assert_eq!(
        next_key_number(CASE, store, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT).await,
        feat + 1,
        "{CASE}: no refusal consumed an htui FEAT key number"
    );

    let written = store
        .close_out_with_follow_ups(
            ids::HTUI_ANA_1,
            &good,
            &follow_ups([]),
            ana_1_summary(),
            &[],
        )
        .await
        .expect(CASE);
    assert!(
        written.follow_ups.is_empty(),
        "{CASE}: an empty map accepts nothing"
    );
    assert_eq!(
        ana_1_status(CASE, store).await,
        Status::Closed,
        "{CASE}: and closes ANA-1"
    );
    assert_eq!(
        store.draft(ok.id).await.expect(CASE),
        Some(ok.clone()),
        "{CASE}: the good draft is still pending"
    );
}
