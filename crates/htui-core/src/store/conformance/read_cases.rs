//! Bodies of the read-only cases (plan D96), and MOD-38 D12 requirement reads.

use super::*;

// ------------------------------------------------------------------------------------------------
// READ_CASES: the read-only half, so the mirror can be a target too (plan D96)
// ------------------------------------------------------------------------------------------------

/// The walk's bound in the fixture's usual scope: the `Platform` workspace, for an `agy` item.
pub(super) fn platform_prompt_scope() -> PromptScope {
    PromptScope::from_scope(&platform_scope(), ids::PROJECT_AGY)
}

/// The fixture's `document.body` for one id, so a case asserts against the seed rather than
/// against a copy of it that a fixture edit would leave stale.
pub(super) fn fixture_document_body(id: DocumentId) -> String {
    crate::fixtures::demo_data()
        .documents
        .into_iter()
        .find(|document| document.id == id)
        .expect("the fixture holds that document")
        .body
}

/// `ReadStore::document` answers the row **with its body**, and `None` for an id nothing has.
///
/// `documents()` answers heads, which is what a list needs and what every shipped caller uses; the
/// prompt assembler needs the text, and reading a body through a head would be a second round trip
/// per document (`docs/ANA-5.md` §8).
pub(super) async fn document_body_round_trip<S: ReadStore>(store: &S) {
    let found = store
        .document(ids::DOC_FEAT_1_PLAN_V2)
        .await
        .expect("document_body_round_trip: the read must not fail")
        .expect("document_body_round_trip: the fixture holds plan v2");
    assert_eq!(
        (found.item_id, found.kind.as_str(), found.version),
        (ids::HTUI_FEAT_1, "plan", 2),
        "document_body_round_trip: the row is the one that was asked for"
    );
    assert_eq!(
        found.body,
        fixture_document_body(ids::DOC_FEAT_1_PLAN_V2),
        "document_body_round_trip: the body is the seeded one, byte for byte"
    );

    assert!(
        store
            .document(DocumentId::new())
            .await
            .expect("document_body_round_trip: an unknown id is not an error")
            .is_none(),
        "document_body_round_trip: an id nothing has is None, not a default row"
    );
}

/// `documents_of_kinds` answers the **latest version of each kind, in the caller's order**, and
/// omits a kind the item has no row for.
///
/// The order is the caller's because `docs/ANA-5.md` §4.7 rule 3 renders documents in the phase's
/// `input_kinds` order and the prompt digest is a function of that order; a store that sorted
/// would make itself the authority on something the step graph owns. An empty `kinds` is the
/// preview's form (plan D103) and orders by kind **bytes**, so Postgres's collation and the
/// mirror's byte order cannot disagree.
pub(super) async fn documents_of_kinds_latest_per_kind_in_order<S: ReadStore>(store: &S) {
    let shape = |documents: &[Document]| {
        documents
            .iter()
            .map(|document| (document.kind.clone(), document.version))
            .collect::<Vec<_>>()
    };
    let prd = ("prd".to_owned(), 1);
    let plan = ("plan".to_owned(), 2);

    let asked = store
        .documents_of_kinds(ids::HTUI_FEAT_1, &["prd".to_owned(), "plan".to_owned()])
        .await
        .expect("documents_of_kinds_latest_per_kind_in_order: the read must not fail");
    assert_eq!(
        shape(&asked),
        vec![prd.clone(), plan.clone()],
        "documents_of_kinds_latest_per_kind_in_order: kinds order, and plan v1 loses to v2"
    );

    let reversed = store
        .documents_of_kinds(
            ids::HTUI_FEAT_1,
            &["plan".to_owned(), "prd".to_owned(), "missing".to_owned()],
        )
        .await
        .expect("documents_of_kinds_latest_per_kind_in_order: the second read must not fail");
    assert_eq!(
        shape(&reversed),
        vec![plan.clone(), prd.clone()],
        "documents_of_kinds_latest_per_kind_in_order: the caller's order, and an absent kind is \
         omitted rather than an error"
    );

    let all = store
        .documents_of_kinds(ids::HTUI_FEAT_1, &[])
        .await
        .expect("documents_of_kinds_latest_per_kind_in_order: the third read must not fail");
    assert_eq!(
        shape(&all),
        vec![plan, prd],
        "documents_of_kinds_latest_per_kind_in_order: an empty `kinds` is every kind in byte order"
    );

    assert!(
        store
            .documents_of_kinds(ids::HTUI_FEAT_3, &["plan".to_owned()])
            .await
            .expect("documents_of_kinds_latest_per_kind_in_order: the fourth read must not fail")
            .is_empty(),
        "documents_of_kinds_latest_per_kind_in_order: an item with no documents answers none"
    );

    // The two empties together, which is the combination that has to be written down: a store that
    // resolves "every kind" by listing the item's kinds and re-entering itself has an item with no
    // documents as its non-terminating case, and `MemStore` did — the read overflowed the stack
    // rather than answering. It is a normal call: the preview's form of this read passes no kinds
    // (plan D103) and an item may have no documents yet.
    assert!(
        store
            .documents_of_kinds(ids::HTUI_FEAT_3, &[])
            .await
            .expect("documents_of_kinds_latest_per_kind_in_order: the fifth read must not fail")
            .is_empty(),
        "documents_of_kinds_latest_per_kind_in_order: an empty `kinds` on an item with no \
         documents is an empty answer, not a recursion"
    );
}

/// `ReadStore::project` answers the row with its `settings` document, and `None` for an unknown
/// id.
///
/// The settings column is where the prompt's `token_budget` rung lives (`docs/ANA-5.md` §4.4), and
/// it is mirrored, which is why this is a trait method rather than an inherent read beside
/// `project_settings` — that one returns the column alone and `run_read_case` could not call it.
pub(super) async fn project_row_has_settings<S: ReadStore>(store: &S) {
    let project = store
        .project(ids::PROJECT_HTUI)
        .await
        .expect("project_row_has_settings: the read must not fail")
        .expect("project_row_has_settings: the fixture holds `htui`");
    assert_eq!(
        project.slug, "htui",
        "project_row_has_settings: the row is the one that was asked for"
    );
    assert_eq!(
        project.settings.get("token_budget").and_then(Value::as_i64),
        Some(120_000),
        "project_row_has_settings: the settings document arrives whole, cap and all"
    );

    assert!(
        store
            .project(ProjectId::new())
            .await
            .expect("project_row_has_settings: an unknown id is not an error")
            .is_none(),
        "project_row_has_settings: an id nothing has is None"
    );
}

/// The diamond of the fixture's §4.3 walk: `htui:ANA-1` is reached at depth 2 down **both** arms
/// and must be rendered **once**, at that depth, with its summary.
///
/// The shipped `UNION` of `docs/ANA-9.md` §7.3 dedups whole rows, that is `(item_id, depth)`
/// pairs, so a diamond emitted the same item twice and the prompt carried its summary twice — a
/// digest that depended on edge insertion order. `MIN(depth)` is the amendment, and this is what
/// asserts it on every backend.
///
/// The whole vector is compared against a canonically re-sorted copy of itself, because the order
/// is the contract: Postgres orders `qualified_key` by the database collation and the SQLite
/// mirror by byte value, so a backend that forgot the Rust re-sort would still pass every
/// per-entry assertion here.
pub(super) async fn upstream_diamond_dedup<S: ReadStore>(store: &S) {
    let scope = platform_prompt_scope();
    let two = store
        .upstream_summaries(ids::AGY_FIX_1, 2, &scope)
        .await
        .expect("upstream_diamond_dedup: the walk must not fail");

    assert_eq!(
        two.iter()
            .map(|entry| (entry.qualified_key.as_str(), entry.depth))
            .collect::<Vec<_>>(),
        vec![
            ("agy:ANA-1", 1),
            ("htui:TOOL-1", 1),
            ("vulkan-tutorials:FEAT-1", 1),
            ("htui:ANA-1", 2),
        ],
        "upstream_diamond_dedup: canonical order is depth, then qualified_key bytes, then id"
    );

    let apex: Vec<&UpstreamEntry> = two
        .iter()
        .filter(|entry| entry.item_id == ids::HTUI_ANA_1)
        .collect();
    assert_eq!(
        apex.len(),
        1,
        "upstream_diamond_dedup: two paths reach ANA-1 and it is rendered once, got {apex:?}"
    );
    assert_eq!(
        (apex[0].depth, apex[0].in_scope, apex[0].summary.is_some()),
        (2, true, true),
        "upstream_diamond_dedup: at its minimum depth, in scope, with the summary document"
    );
    assert_eq!(
        apex[0].summary.as_deref(),
        Some(fixture_document_body(ids::DOC_ANA_1_SUMMARY).as_str()),
        "upstream_diamond_dedup: the summary is the document body, verbatim"
    );

    let mut canonical = two.clone();
    UpstreamEntry::sort_canonical(&mut canonical);
    assert_eq!(
        two, canonical,
        "upstream_diamond_dedup: the walk returns canonical order, not the backend's ORDER BY"
    );

    let one = store
        .upstream_summaries(ids::AGY_FIX_1, 1, &scope)
        .await
        .expect("upstream_diamond_dedup: the one-hop walk must not fail");
    assert!(
        !one.iter().any(|entry| entry.item_id == ids::HTUI_ANA_1),
        "upstream_diamond_dedup: ANA-1 is two hops out and `hops == 1` does not reach it"
    );
    assert!(
        one.iter().all(|entry| entry.depth == 1),
        "upstream_diamond_dedup: `hops == 1` is the first ring and nothing else, got {one:?}"
    );

    let none = store
        .upstream_summaries(ids::AGY_FIX_1, 0, &scope)
        .await
        .expect("upstream_diamond_dedup: a zero-hop walk is not an error");
    assert!(
        none.is_empty(),
        "upstream_diamond_dedup: `hops == 0` is no upstream at all — the root is the step's own \
         item and is never an entry, unlike `links(id, 0)`"
    );

    // Directed and kind-filtered, both in one assertion: `agy:FEAT-1` is one undirected hop from
    // `agy:FIX-1`'s neighbourhood through the `relates` edge `AGY_FEAT_1 -> HTUI_FEAT_2`, and
    // `htui:FEAT-1` is reachable from `htui:ANA-1` only by following an `origin` edge backwards.
    let reached: Vec<&str> = two
        .iter()
        .map(|entry| entry.qualified_key.as_str())
        .collect();
    assert!(
        !reached.contains(&"htui:FEAT-1") && !reached.contains(&"agy:FEAT-1"),
        "upstream_diamond_dedup: the walk follows `to_item_id` only, and only `blocked_by` and \
         `origin`, got {reached:?}"
    );
}

/// `docs/ANA-5.md` §4.3's third render state: in scope, and nobody has written a summary yet.
///
/// It is the common case rather than the edge case — `document.kind = 'summary'` is written at
/// close-out and `done` is not `closed` — and it is a different fact from the `R-PRM-2` stub: this
/// one names an item the agent can go and read documents about.
pub(super) async fn upstream_in_scope_no_summary<S: ReadStore>(store: &S) {
    let entries = store
        .upstream_summaries(ids::AGY_FIX_1, 2, &platform_prompt_scope())
        .await
        .expect("upstream_in_scope_no_summary: the walk must not fail");

    // MOD-144: the entries carry the latest graph run, so the state is the derived one.
    for (item, key, state) in [
        (ids::AGY_ANA_1, "agy:ANA-1", ItemState::Done),
        (ids::HTUI_TOOL_1, "htui:TOOL-1", ItemState::NeedsYou),
    ] {
        let entry = entries
            .iter()
            .find(|entry| entry.item_id == item)
            .unwrap_or_else(|| panic!("upstream_in_scope_no_summary: {key} is one hop out"));
        assert_eq!(
            (
                entry.qualified_key.as_str(),
                entry.depth,
                entry.in_scope,
                entry.summary.is_none(),
                entry.state(),
            ),
            (key, 1, true, true, state),
            "upstream_in_scope_no_summary: {key} renders as `no summary yet`"
        );
        assert!(
            entry.is_pending() && !entry.is_summary(),
            "upstream_in_scope_no_summary: {key} is Pending, not Summary"
        );
    }
}

/// `R-PRM-2`'s stub, and the separability the amended query exists for.
///
/// `vulkan-tutorials:FEAT-1` is in the `Graphics` workspace, so under the `Platform` scope it is
/// out of scope. And under a **project-only** bound (`R-ENT-2`, no workspace), `htui:ANA-1` is out
/// of scope with `summary == None` even though its summary document exists and the same walk
/// returned it a moment ago: `in_scope` and `summary.is_some()` are two facts, and the shipped
/// query conflated them into one `NULL`.
pub(super) async fn upstream_out_of_scope_stub<S: ReadStore>(store: &S) {
    let entries = store
        .upstream_summaries(ids::AGY_FIX_1, 2, &platform_prompt_scope())
        .await
        .expect("upstream_out_of_scope_stub: the walk must not fail");
    let stub = entries
        .iter()
        .find(|entry| entry.item_id == ids::VULKAN_FEAT_1)
        .expect("upstream_out_of_scope_stub: the cross-workspace origin is still reached");
    assert_eq!(
        (
            stub.qualified_key.as_str(),
            stub.depth,
            stub.in_scope,
            stub.summary.as_deref(),
        ),
        ("vulkan-tutorials:FEAT-1", 1, false, None),
        "upstream_out_of_scope_stub: an item outside the workspace is a stub, summary unread"
    );
    assert!(
        !stub.is_summary() && !stub.is_pending(),
        "upstream_out_of_scope_stub: a stub is neither of the two in-scope states"
    );

    let project_only = store
        .upstream_summaries(
            ids::AGY_FIX_1,
            2,
            &PromptScope::project_only(ids::PROJECT_AGY),
        )
        .await
        .expect("upstream_out_of_scope_stub: the project-only walk must not fail");
    assert_eq!(
        project_only
            .iter()
            .map(|entry| (entry.qualified_key.as_str(), entry.in_scope))
            .collect::<Vec<_>>(),
        vec![
            ("agy:ANA-1", true),
            ("htui:TOOL-1", false),
            ("vulkan-tutorials:FEAT-1", false),
            ("htui:ANA-1", false),
        ],
        "upstream_out_of_scope_stub: with no workspace the bound is the one project"
    );
    assert_eq!(
        project_only
            .iter()
            .find(|entry| entry.item_id == ids::HTUI_ANA_1)
            .and_then(|entry| entry.summary.as_deref()),
        None,
        "upstream_out_of_scope_stub: an out-of-scope item's summary is not read, though it exists"
    );
}

/// The fixture's `run` row for one id, so a case asserts against the seed rather than against a
/// copy of it a fixture edit would leave stale.
pub(super) fn fixture_run(id: RunId) -> Run {
    crate::fixtures::demo_data()
        .runs
        .into_iter()
        .find(|row| row.id == id)
        .expect("the fixture holds that run")
}

/// The fixture's `run_step` rows of one run, in the order [`ReadStore::run_steps`] promises.
pub(super) fn fixture_steps(run: RunId) -> Vec<RunStep> {
    let mut rows: Vec<RunStep> = crate::fixtures::demo_data()
        .steps
        .into_iter()
        .filter(|row| row.run_id == run)
        .collect();
    rows.sort_by_key(|row| (row.position, row.attempt, row.fanout_index));
    rows
}

/// `run` and `run_steps` answer the seeded rows whole, in `(position, attempt, fanout_index)`
/// order, and a list read is total where a row read is optional.
///
/// Leg (g) is the three-builder pin: `RunStepSummary` is assembled separately by `MemStore`, by
/// `PgStore`'s SQL and by the mirror's, and the only thing that keeps the three from drifting is a
/// case that reads the same columns both ways on all three. `updated_at` is deliberately taken
/// from the answer rather than compared: it is the trigger's on Postgres and the store's own in
/// memory, and is never asserted equal across backends (blueprint F-S).
pub(super) async fn run_and_steps_round_trip<S: ReadStore>(store: &S) {
    const CASE: &str = "run_and_steps_round_trip";
    let seeded = fixture_run(ids::RUN_1);
    let found = run_row(CASE, store, ids::RUN_1).await;
    assert_eq!(
        found,
        Run {
            updated_at: found.updated_at,
            ..seeded
        },
        "{CASE}: every column of the seeded run reads back"
    );
    assert!(
        found.repo_scope.is_empty(),
        "{CASE}: a run seeded before 0003 declares no scope"
    );
    assert_eq!(
        (found.lease_box_id, found.lease_expires_at),
        (None, None),
        "{CASE}: and holds no lease"
    );
    let snapshot: GraphSnapshot = serde_json::from_value(
        found
            .graph_snapshot
            .clone()
            .unwrap_or_else(|| panic!("{CASE}: a graph run carries its snapshot")),
    )
    .unwrap_or_else(|error| panic!("{CASE}: the snapshot decodes as §5.1's type, got {error}"));
    assert_eq!(
        snapshot.v,
        GraphSnapshot::V1,
        "{CASE}: the fixture's runs predate MOD-138 (F4), so their snapshots are v1"
    );
    assert_eq!(
        snapshot.phases.len(),
        4,
        "{CASE}: the `feature` graph's four phases survive the round trip through JSONB"
    );

    assert_eq!(
        run_row(CASE, store, ids::RUN_2).await.status,
        RunStatus::Queued,
        "{CASE}: the fixture's only active run"
    );
    assert_eq!(
        run_row(CASE, store, ids::RUN_3).await.item_id,
        Some(ids::HTUI_ANA_1),
        "{CASE}: the fan-out run belongs to ANA-1"
    );
    assert_eq!(
        store.run(RunId::new()).await.expect(CASE),
        None,
        "{CASE}: an unknown run is None, not an error"
    );

    let steps = store.run_steps(ids::RUN_1).await.expect(CASE);
    assert_eq!(
        steps.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![
            ids::STEP_PRD,
            ids::STEP_PLAN,
            ids::STEP_IMPL,
            ids::STEP_REVIEW
        ],
        "{CASE}: position order"
    );
    assert!(
        steps.iter().all(|row| row.attempt == 1),
        "{CASE}: ANA-2 §4.4 counts attempts from one (plan D13)"
    );
    assert!(
        steps
            .iter()
            .all(|row| row.verify_outcome.is_none() && row.promoted_at.is_none()),
        "{CASE}: the 0003 columns are NULL on a row seeded before them"
    );
    assert_eq!(
        steps,
        fixture_steps(ids::RUN_1)
            .into_iter()
            .zip(&steps)
            .map(|(seeded, found)| RunStep {
                updated_at: found.updated_at,
                ..seeded
            })
            .collect::<Vec<_>>(),
        "{CASE}: every other column of every seeded step reads back"
    );

    let fanout = store.run_steps(ids::RUN_3).await.expect(CASE);
    assert_eq!(
        fanout
            .iter()
            .map(|row| (row.id, row.fanout_index, row.selected, row.status))
            .collect::<Vec<_>>(),
        vec![
            (ids::STEP_R3_RESEARCH_A, 0, Some(true), StepStatus::Done),
            (
                ids::STEP_R3_RESEARCH_B,
                1,
                Some(false),
                StepStatus::Superseded
            ),
        ],
        "{CASE}: the winner sorts first and only it is selected"
    );
    assert!(
        store.run_steps(RunId::new()).await.expect(CASE).is_empty(),
        "{CASE}: an unknown run has no steps, and is not NotFound"
    );

    for item in [ids::HTUI_ANA_1, ids::HTUI_FEAT_1] {
        for summary in store.runs(item).await.expect(CASE) {
            let rows = store.run_steps(summary.id).await.expect(CASE);
            for listed in &summary.steps {
                let row = rows
                    .iter()
                    .find(|row| row.id == listed.id)
                    .unwrap_or_else(|| panic!("{CASE}: step {} is a row of its run", listed.id));
                assert_eq!(
                    (
                        listed.usage.clone(),
                        listed.selected,
                        listed.exit_code,
                        listed.verify_outcome,
                        listed.promoted_at,
                    ),
                    (
                        row.usage.clone(),
                        row.selected,
                        row.exit_code,
                        row.verify_outcome,
                        row.promoted_at,
                    ),
                    "{CASE}: the summary projection and the row agree on step {}",
                    listed.id
                );
                let expected = match row.agent_id {
                    Some(id) if id == ids::AGENT_CLAUDE => Some("claude"),
                    Some(id) if id == ids::AGENT_AGY => Some("agy"),
                    _ => None,
                };
                assert_eq!(
                    listed.agent_name.as_deref(),
                    expected,
                    "{CASE}: agent_name is denormalised from agent_id on step {}",
                    listed.id
                );
            }
        }
    }
}

/// `step_trees` and `step_commits` are total reads: an empty answer for a step with no rows, and
/// for an id nothing has, never `NotFound`.
///
/// The fixture seeds no `repo`, so no tree or commit row can exist here (blueprint F-P); row
/// content is `trees_and_commits_round_trip` on both writers and
/// `pg_criteria.rs::step_tree_rows_cascade_with_their_step` on Postgres.
///
/// That is the whole of what this case can claim, and it is less than its name suggests: both
/// writer twins are [`WriteStore`] cases, which a `CacheStore` cannot run, so a mirror that
/// answers `Ok(vec![])` unconditionally - one carrying neither table - passes this byte for byte.
/// The compensating control is T2's `crates/htui-store/tests/cache.rs` tree case, which is the
/// only thing pinning that the mirror carries `run_step_tree` and `run_step_commit` at all.
pub(super) async fn trees_and_commits_read_back<S: ReadStore>(store: &S) {
    const CASE: &str = "trees_and_commits_read_back";
    for step in [
        ids::STEP_PRD,
        ids::STEP_PLAN,
        ids::STEP_IMPL,
        ids::STEP_REVIEW,
        ids::STEP_R2_PRD,
        ids::STEP_R3_RESEARCH_A,
        ids::STEP_R3_RESEARCH_B,
        StepId::new(),
    ] {
        assert_eq!(
            store.step_trees(step).await.expect(CASE),
            Vec::new(),
            "{CASE}: step {step} has no tree row, and asking is not an error"
        );
        assert_eq!(
            store.step_commits(step).await.expect(CASE),
            Vec::new(),
            "{CASE}: step {step} has no commit row, and asking is not an error"
        );
    }
}

/// ANA-2 §4.2's resolver on the seeded fan-out: this run's selected output wins, a loser's higher
/// version is skipped, and a kind the item has no eligible row for comes back as `None`.
///
/// The writer-side twin is `write_document_allocates_its_version`, which builds the same shape by
/// hand; this one proves the mirror answers it too.
pub(super) async fn resolve_inputs_prefers_this_run_and_skips_losers<S: ReadStore>(store: &S) {
    const CASE: &str = "resolve_inputs_prefers_this_run_and_skips_losers";
    let asked = [
        "research".to_owned(),
        "verdict".to_owned(),
        "missing".to_owned(),
    ];
    let resolved = store
        .resolve_inputs(ids::HTUI_ANA_1, ids::RUN_3, &asked)
        .await
        .expect(CASE);
    assert_eq!(
        resolved
            .iter()
            .map(|row| (
                row.kind.as_str(),
                row.document.as_ref().map(|document| document.id)
            ))
            .collect::<Vec<_>>(),
        vec![
            ("research", Some(ids::DOC_ANA_1_RESEARCH_V2)),
            ("verdict", Some(ids::DOC_ANA_1_VERDICT)),
            ("missing", None),
        ],
        "{CASE}: one entry per requested kind in request order; the loser's v3 is skipped"
    );
    assert_eq!(
        store
            .documents_of_kinds(ids::HTUI_ANA_1, &["research".to_owned()])
            .await
            .expect(CASE)
            .first()
            .map(|row| row.id),
        Some(ids::DOC_ANA_1_RESEARCH_V3),
        "{CASE}: documents_of_kinds ranks by version alone — plan D2's contrast"
    );

    let other_run = store
        .resolve_inputs(ids::HTUI_ANA_1, ids::RUN_1, &["research".to_owned()])
        .await
        .expect(CASE);
    assert_eq!(
        other_run
            .first()
            .and_then(|row| row.document.as_ref())
            .map(|row| row.id),
        Some(ids::DOC_ANA_1_RESEARCH_V2),
        "{CASE}: another run's selected v2 is newer than the hand-written v1, so it is read"
    );

    let every_kind = store
        .resolve_inputs(ids::HTUI_ANA_1, ids::RUN_3, &[])
        .await
        .expect(CASE);
    assert_eq!(
        every_kind
            .iter()
            .map(|row| row.kind.as_str())
            .collect::<Vec<_>>(),
        vec!["research", "summary", "verdict"],
        "{CASE}: an empty `kinds` is every kind the item has, in byte order"
    );
    assert!(
        every_kind.iter().all(|row| row.document.is_some()),
        "{CASE}: each of those kinds has an eligible row"
    );

    let not_a_loser = store
        .resolve_inputs(ids::HTUI_FEAT_1, ids::RUN_1, &["plan".to_owned()])
        .await
        .expect(CASE);
    assert_eq!(
        not_a_loser
            .first()
            .and_then(|row| row.document.as_ref())
            .map(|row| row.id),
        Some(ids::DOC_FEAT_1_PLAN_V2),
        "{CASE}: a NULL `selected` is not a loser, so the latest version of this run's output wins"
    );

    let unknown = store
        .resolve_inputs(ItemId::new(), ids::RUN_1, &["x".to_owned()])
        .await
        .expect(CASE);
    assert_eq!(
        unknown.len(),
        1,
        "{CASE}: an unknown item still answers one entry per requested kind"
    );
    assert!(
        unknown.first().is_some_and(|row| row.document.is_none()),
        "{CASE}: and resolves it to None rather than refusing"
    );
}

// ---- MOD-38 (plan D12): the requirement reads, over the fixture ------------------------------

/// The fixture's requirement row `id`, as [`crate::fixtures::demo_data`] builds it.
pub(super) fn fixture_requirement(id: RequirementId) -> Requirement {
    crate::fixtures::demo_data()
        .requirements
        .into_iter()
        .find(|row| row.id == id)
        .unwrap_or_else(|| panic!("requirement {id} is a fixture row"))
}

/// A fixture citation as [`ReadStore::item_requirements`] answers it, `suspect` derived.
pub(super) fn fixture_citation(
    requirement: RequirementId,
    kind: CitationKind,
    stamp: i32,
) -> ItemCitation {
    let requirement = fixture_requirement(requirement);
    let suspect = requirement.makes_suspect(stamp);
    ItemCitation {
        requirement,
        kind,
        requirement_version: stamp,
        proposed_by_step_id: None,
        suspect,
    }
}

/// The spec header and the areas read back as the fixture wrote them; a project with none
/// answers `None` and an empty list rather than an error.
pub(super) async fn requirement_spec_and_areas_read_back<S: ReadStore>(store: &S) {
    const CASE: &str = "requirement_spec_and_areas_read_back";
    let data = crate::fixtures::demo_data();

    assert_eq!(
        store.requirement_spec(ids::PROJECT_HTUI).await.expect(CASE),
        data.requirement_specs.first().cloned(),
        "{CASE}: htui's header, v1, owned by the fixture user"
    );
    assert_eq!(
        store.requirement_spec(ids::PROJECT_AGY).await.expect(CASE),
        None,
        "{CASE}: agy has no header"
    );
    let areas = store
        .requirement_areas(ids::PROJECT_HTUI)
        .await
        .expect(CASE);
    assert_eq!(
        areas
            .iter()
            .map(|row| (row.code.as_str(), row.position))
            .collect::<Vec<_>>(),
        vec![("ENT", 0), ("STO", 1)],
        "{CASE}: htui's two areas in position order"
    );
    let of = |project: ProjectId| {
        data.requirement_areas
            .iter()
            .filter(|row| row.project_id == project)
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(
        areas,
        of(ids::PROJECT_HTUI),
        "{CASE}: each area reads back whole"
    );
    assert_eq!(
        store.requirement_areas(ids::PROJECT_AGY).await.expect(CASE),
        of(ids::PROJECT_AGY),
        "{CASE}: agy has its one area, DRV (MOD-118 M1 D15)"
    );
    assert_eq!(
        store
            .requirement_areas(ids::PROJECT_VULKAN)
            .await
            .expect(CASE),
        Vec::new(),
        "{CASE}: vulkan-tutorials has no areas"
    );
}

/// Plan D14: every [`RequirementFilter`] field is a conjunct, `None` does not filter, and the
/// text filter is a case-insensitive literal substring of the key or the body. Rows come in
/// `(area_code, number)` order.
pub(super) async fn requirements_filter_by_area_state_priority_and_text<S: ReadStore>(store: &S) {
    const CASE: &str = "requirements_filter_by_area_state_priority_and_text";
    let keys = |rows: &[Requirement]| rows.iter().map(|row| row.key.clone()).collect::<Vec<_>>();

    let all = store
        .requirements(ids::PROJECT_HTUI, &RequirementFilter::default())
        .await
        .expect(CASE);
    assert_eq!(
        all,
        [ids::REQ_ENT_1, ids::REQ_ENT_2, ids::REQ_STO_1]
            .into_iter()
            .map(fixture_requirement)
            .collect::<Vec<_>>(),
        "{CASE}: the default filter is every requirement, whole, in key order"
    );
    for (filter, expected, why) in [
        (
            RequirementFilter {
                area_codes: Some(vec!["STO".to_owned()]),
                ..RequirementFilter::default()
            },
            vec!["R-STO-1"],
            "one area",
        ),
        (
            RequirementFilter {
                priorities: Some(vec![Priority::Later]),
                ..RequirementFilter::default()
            },
            vec!["R-ENT-2"],
            "one priority",
        ),
        (
            RequirementFilter {
                states: Some(vec![RequirementState::Withdrawn]),
                ..RequirementFilter::default()
            },
            Vec::new(),
            "no withdrawn requirement in the fixture",
        ),
        (
            RequirementFilter {
                text: Some("r-ent".to_owned()),
                ..RequirementFilter::default()
            },
            vec!["R-ENT-1", "R-ENT-2"],
            "a key match, case-insensitive",
        ),
        (
            RequirementFilter {
                text: Some("MIRROR".to_owned()),
                ..RequirementFilter::default()
            },
            vec!["R-STO-1"],
            "a body match, case-insensitive",
        ),
        (
            RequirementFilter {
                area_codes: Some(vec!["ENT".to_owned()]),
                priorities: Some(vec![Priority::Must]),
                ..RequirementFilter::default()
            },
            vec!["R-ENT-1"],
            "two fields are a conjunction",
        ),
    ] {
        assert_eq!(
            keys(
                &store
                    .requirements(ids::PROJECT_HTUI, &filter)
                    .await
                    .expect(CASE)
            ),
            expected,
            "{CASE}: {why}"
        );
    }
    assert_eq!(
        store
            .requirements(ids::PROJECT_AGY, &RequirementFilter::default())
            .await
            .expect(CASE),
        [ids::REQ_DRV_1, ids::REQ_DRV_1_1, ids::REQ_DRV_1_2]
            .into_iter()
            .map(fixture_requirement)
            .collect::<Vec<_>>(),
        "{CASE}: agy's split of W-PLT-1, each child after its parent (MOD-118 M1 D15)"
    );
    assert_eq!(
        store
            .requirements(ids::PROJECT_VULKAN, &RequirementFilter::default())
            .await
            .expect(CASE),
        Vec::new(),
        "{CASE}: vulkan-tutorials has none"
    );

    for row in &all {
        assert_eq!(
            store.requirement(row.id).await.expect(CASE).as_ref(),
            Some(row),
            "{CASE}: {} reads the same alone as in the list",
            row.key
        );
    }
    assert_eq!(
        store.requirement(RequirementId::new()).await.expect(CASE),
        None,
        "{CASE}: an unknown id is None"
    );
}

/// Plan D11 on the fixture: `ANA-1` cites `R-ENT-1` at v1 while it stands at v2, so that one
/// citation is suspect; `ANA-2`'s `amends` is at v2 and is not; a tombstone is not a citation.
pub(super) async fn item_citations_derive_suspect<S: ReadStore>(store: &S) {
    const CASE: &str = "item_citations_derive_suspect";

    for (item, expected, why) in [
        (
            ids::HTUI_ANA_1,
            vec![fixture_citation(ids::REQ_ENT_1, CitationKind::Addresses, 1)],
            "stamped at v1 against v2: suspect",
        ),
        (
            ids::HTUI_ANA_2,
            vec![fixture_citation(ids::REQ_ENT_1, CitationKind::Amends, 2)],
            "the deciding item's citation is at the current version",
        ),
        (
            ids::HTUI_FEAT_1,
            vec![fixture_citation(ids::REQ_STO_1, CitationKind::Addresses, 1)],
            "current",
        ),
        (ids::HTUI_FEAT_2, Vec::new(), "a tombstone is not listed"),
        (ids::AGY_FEAT_1, Vec::new(), "an item that cites nothing"),
        (
            ItemId::new(),
            Vec::new(),
            "an unknown item is empty, not an error",
        ),
    ] {
        assert_eq!(
            store.item_requirements(item).await.expect(CASE),
            expected,
            "{CASE}: {why}"
        );
    }
    assert!(
        fixture_citation(ids::REQ_ENT_1, CitationKind::Addresses, 1).suspect,
        "{CASE}: the fixture's one suspect citation (precondition)"
    );
}

/// ANA-11 §4.3's coverage on the fixture: each citing item's state (MOD-144: derived from its
/// latest graph run) and resolution, suspect derived, in item key order; the tombstone is absent.
pub(super) async fn coverage_carries_status_and_resolution<S: ReadStore>(store: &S) {
    const CASE: &str = "coverage_carries_status_and_resolution";
    let view = |rows: Vec<CoverageRow>| {
        rows.into_iter()
            .map(|row| {
                (
                    row.item.id,
                    row.item.state(),
                    row.resolution,
                    row.kind,
                    row.requirement_version,
                    row.suspect,
                )
            })
            .collect::<Vec<_>>()
    };

    assert_eq!(
        view(
            store
                .requirement_coverage(ids::REQ_ENT_1)
                .await
                .expect(CASE)
        ),
        vec![
            (
                ids::HTUI_ANA_1,
                ItemState::Done,
                None,
                CitationKind::Addresses,
                1,
                true
            ),
            (
                ids::HTUI_ANA_2,
                ItemState::Open,
                None,
                CitationKind::Amends,
                2,
                false
            ),
        ],
        "{CASE}: R-ENT-1 is addressed by ANA-1 (suspect) and was amended by ANA-2"
    );
    assert_eq!(
        view(
            store
                .requirement_coverage(ids::REQ_STO_1)
                .await
                .expect(CASE)
        ),
        vec![
            (
                ids::HTUI_FEAT_1,
                ItemState::Running,
                None,
                CitationKind::Addresses,
                1,
                false
            ),
            (
                ids::HTUI_FIX_1,
                ItemState::Closed,
                Some(Resolution::Done),
                CitationKind::Addresses,
                1,
                false
            ),
        ],
        "{CASE}: R-STO-1 is addressed by the open FEAT-1 and the closed FIX-1"
    );
    assert_eq!(
        store
            .requirement_coverage(ids::REQ_ENT_2)
            .await
            .expect(CASE),
        Vec::new(),
        "{CASE}: R-ENT-2's only citation is a tombstone"
    );
    assert_eq!(
        store
            .item(ids::HTUI_FIX_1)
            .await
            .expect(CASE)
            .and_then(|row| row.resolution),
        Some(Resolution::Done),
        "{CASE}: the item row carries the same resolution"
    );
}

/// MOD-118 M1 D2/D3: per project the store answers, the batch coverage read grouped by
/// requirement is `requirement_coverage(id)` for each of `requirements(project)` in list order,
/// and [`CoverageState::of_set`] over every row read and the batch equals the store walk
/// ([`requirement_coverage_state`]) for every row. On a store holding the Platform scope row (the
/// mirror refreshes only the three projects, so its scope rows read empty), D15's nested split
/// decides as expected.
pub(super) async fn project_coverage_agrees_with_the_walk_over_the_fixture<S: ReadStore>(
    store: &S,
) {
    const CASE: &str = "project_coverage_agrees_with_the_walk_over_the_fixture";
    let mut rows: Vec<Requirement> = Vec::new();
    let mut citations: std::collections::HashMap<RequirementId, Vec<CoverageRow>> =
        std::collections::HashMap::new();
    for project in [
        ids::PROJECT_HTUI,
        ids::PROJECT_AGY,
        ids::PROJECT_VULKAN,
        ids::PROJECT_SCOPE_PLATFORM,
        ids::PROJECT_SCOPE_GRAPHICS,
    ] {
        let listed = store
            .requirements(project, &RequirementFilter::default())
            .await
            .expect(CASE);
        let batch = store
            .project_requirement_coverage(project)
            .await
            .expect(CASE);
        let mut expected: Vec<(RequirementId, CoverageRow)> = Vec::new();
        for row in &listed {
            let one = store.requirement_coverage(row.id).await.expect(CASE);
            expected.extend(one.iter().cloned().map(|coverage| (row.id, coverage)));
            if !one.is_empty() {
                citations.insert(row.id, one);
            }
        }
        assert_eq!(
            batch, expected,
            "{CASE}: {project}'s batch is each requirement's coverage, in list order"
        );
        rows.extend(listed);
    }
    assert_eq!(
        store
            .project_requirement_coverage(ProjectId::new())
            .await
            .expect(CASE),
        Vec::new(),
        "{CASE}: an unknown project is empty, not an error"
    );
    assert!(
        citations.contains_key(&ids::REQ_STO_1) && citations.contains_key(&ids::REQ_DRV_1_1),
        "{CASE}: the fixture's citations are read (precondition)"
    );

    let states = CoverageState::of_set(&rows, &citations);
    assert_eq!(states.len(), rows.len(), "{CASE}: one state per row");
    for row in &rows {
        assert_eq!(
            states[&row.id],
            requirement_coverage_state(store, row.id).await.expect(CASE),
            "{CASE}: {} derives as the store walk decides",
            row.key
        );
    }

    let holds_platform = !store
        .requirements(ids::PROJECT_SCOPE_PLATFORM, &RequirementFilter::default())
        .await
        .expect(CASE)
        .is_empty();
    if holds_platform {
        for (id, expected, key) in [
            (ids::REQ_DRV_1_1, CoverageState::InProgress, "R-DRV-1.1"),
            (ids::REQ_DRV_1_2, CoverageState::Open, "R-DRV-1.2"),
            (ids::REQ_DRV_1, CoverageState::InProgress, "R-DRV-1"),
            (ids::REQ_PLT_1_1, CoverageState::Open, "W-PLT-1.1"),
            (ids::REQ_PLT_1, CoverageState::InProgress, "W-PLT-1"),
        ] {
            assert_eq!(states[&id], expected, "{CASE}: {key} (MOD-118 M1 D15)");
        }
    }
}

/// Plan D12: a store that keeps revisions answers them in version order; the mirror keeps none
/// and says so with `None` rather than an empty history.
pub(super) async fn requirement_revisions_or_not_cached<S: ReadStore>(store: &S) {
    const CASE: &str = "requirement_revisions_or_not_cached";
    let expected: Vec<RequirementRevision> = crate::fixtures::demo_data()
        .requirement_revisions
        .into_iter()
        .filter(|row| row.requirement_id == ids::REQ_ENT_1)
        .collect();
    assert_eq!(
        expected
            .iter()
            .map(|row| (row.version, row.reason.as_str(), row.amended_by_item_id))
            .collect::<Vec<_>>(),
        vec![(1, "created", None), (2, "amended", Some(ids::HTUI_ANA_2))],
        "{CASE}: fixture precondition"
    );

    match store
        .requirement_revisions(ids::REQ_ENT_1)
        .await
        .expect(CASE)
    {
        None => {}
        Some(rows) => assert_eq!(rows, expected, "{CASE}: R-ENT-1's two revisions, whole"),
    }
    let unknown = store
        .requirement_revisions(RequirementId::new())
        .await
        .expect(CASE);
    assert!(
        unknown.is_none_or(|rows| rows.is_empty()),
        "{CASE}: an unknown id has no history"
    );
}

/// MOD-72 plan D2, D3: the fixture's one `tool_call` (a `read` on `FEAT-1`'s plan step) is the
/// whole answer for `FEAT-1`, its `tool_result` not a second call; an item whose steps recorded no
/// call, one with no run and an unknown one answer nothing.
pub(super) async fn tool_call_counts_read_back<S: ReadStore>(store: &S) {
    const CASE: &str = "tool_call_counts_read_back";
    assert_eq!(
        store.tool_call_counts(ids::HTUI_FEAT_1).await.expect(CASE),
        vec![ToolCallCount {
            step: ids::STEP_PLAN,
            tool_kind: "read".to_owned(),
            calls: 1,
        }],
        "{CASE}: the plan step's one read, its result not counted"
    );
    for item in [ids::HTUI_ANA_1, ids::HTUI_ANA_2, ItemId::new()] {
        assert!(
            store.tool_call_counts(item).await.expect(CASE).is_empty(),
            "{CASE}: {item} recorded no call"
        );
    }
}

/// MOD-43 M2 P3: [`ReadStore::step_tail`] over the fixture's `STEP_PLAN` (`RUN_1`, `done`, `seq`
/// 0..=7). The status and the rows from a `seq` come back together; a `from` past the log is the
/// status with no rows, a negative one reads as 0, and a step this backend has no row for is
/// `None`.
pub(super) async fn step_tail_reads_from_a_seq<S: ReadStore>(store: &S) {
    const CASE: &str = "step_tail_reads_from_a_seq";
    let seqs = |tail: &StepTail| tail.events.iter().map(|e| e.seq).collect::<Vec<_>>();

    let tail = store
        .step_tail(ids::STEP_PLAN, 5)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the plan step has a row"));
    assert_eq!(tail.run, ids::RUN_1, "{CASE}: the step's run");
    assert_eq!(tail.status, StepStatus::Done, "{CASE}: the step's status");
    assert_eq!(seqs(&tail), vec![5, 6, 7], "{CASE}: the rows from seq 5");
    assert!(
        tail.events.iter().all(|e| e.run_step_id == ids::STEP_PLAN),
        "{CASE}: only the plan step's rows"
    );

    let whole = store
        .step_tail(ids::STEP_PLAN, 0)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the plan step has a row"));
    let log = store
        .step_events(ids::STEP_PLAN)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the plan step has a log"));
    assert_eq!(whole.events, log, "{CASE}: from 0 is the whole log");

    let negative = store
        .step_tail(ids::STEP_PLAN, -3)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the plan step has a row"));
    assert_eq!(negative, whole, "{CASE}: a negative from reads as 0");

    let past = store
        .step_tail(ids::STEP_PLAN, 8)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the plan step has a row"));
    assert_eq!(
        past,
        StepTail {
            run: ids::RUN_1,
            status: StepStatus::Done,
            events: Vec::new(),
        },
        "{CASE}: past the log is the status with no rows"
    );

    assert_eq!(
        store.step_tail(StepId::new(), 0).await.expect(CASE),
        None,
        "{CASE}: an unknown step is None"
    );
}
