//! MOD-141 M2 judge and deadline columns.

use super::*;

// ---- MOD-141 M2: the phase's judge and deadline columns (plan D1, D2) -------------------------

/// MOD-141 M2 D2: 0003's `ck_phase_judge_model` on both writers, after the token budget; with its
/// agent the pair is written.
pub(super) async fn a_judge_model_needs_a_judge_agent<S: WriteStore>(store: &S) {
    const CASE: &str = "a_judge_model_needs_a_judge_agent";
    let before = store.phases(ids::GRAPH_HTUI_FEAT).await.expect(CASE);
    constraint_exactly(
        CASE,
        store
            .create_phase(&StepGraphPhase {
                judge_model: Some("opus".to_owned()),
                ..new_phase(ids::GRAPH_HTUI_FEAT, 9, "judged")
            })
            .await,
        &judge_model_without_agent("judged"),
        "create: a judge model alone",
    );
    constraint_exactly(
        CASE,
        store
            .create_phase(&StepGraphPhase {
                judge_model: Some("opus".to_owned()),
                token_budget: Some(0),
                ..new_phase(ids::GRAPH_HTUI_FEAT, 9, "judged")
            })
            .await,
        &phase_token_budget_refusal(0).expect("a budget of 0 is refused"),
        "create: the token budget first",
    );
    assert_eq!(
        store.phases(ids::GRAPH_HTUI_FEAT).await.expect(CASE),
        before,
        "{CASE}: no refused create wrote a row"
    );

    let (graph, _) = scratch_graph(CASE, store, "judged", &["plan", "build"]).await;
    let body = body_now(CASE, store, graph).await;
    let mut kept = body.clone();
    kept.nodes[1].phase.judge_model = Some("opus".to_owned());
    constraint_exactly(
        CASE,
        store.replace_graph(graph, body.graph.revision, kept).await,
        &judge_model_without_agent("build"),
        "replace: a kept node's judge model alone",
    );
    let mut fresh = body.clone();
    fresh.nodes.push(bare_node(StepGraphPhase {
        judge_model: Some("opus".to_owned()),
        ..new_phase(graph, 2, "merge")
    }));
    constraint_exactly(
        CASE,
        store.replace_graph(graph, body.graph.revision, fresh).await,
        &judge_model_without_agent("merge"),
        "replace: a new node's judge model alone",
    );
    assert_eq!(
        body_now(CASE, store, graph).await,
        body,
        "{CASE}: no refused replace wrote anything"
    );

    let mut judged = body.clone();
    judged.nodes[1].phase.judge_agent_id = Some(ids::AGENT_AGY);
    judged.nodes[1].phase.judge_model = Some("opus".to_owned());
    let answer = applied(
        CASE,
        store
            .replace_graph(graph, body.graph.revision, judged)
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            answer.nodes[1].phase.judge_agent_id,
            answer.nodes[1].phase.judge_model.as_deref()
        ),
        (Some(ids::AGENT_AGY), Some("opus")),
        "{CASE}: with its judge agent the pair is written"
    );
    assert_eq!(
        body_now(CASE, store, graph).await,
        answer,
        "{CASE}: graph_body reads the pair back"
    );
}

/// MOD-141 M2 D2: 0003's `deadline_seconds > 0` CHECK on both writers, after the judge rule; a
/// deadline of at least 1 second is written and read back.
pub(super) async fn a_step_deadline_is_at_least_one_second<S: WriteStore>(store: &S) {
    const CASE: &str = "a_step_deadline_is_at_least_one_second";
    let (graph, _) = scratch_graph(CASE, store, "deadlines", &["plan"]).await;
    for seconds in [0, -5] {
        constraint_exactly(
            CASE,
            store
                .create_phase(&StepGraphPhase {
                    deadline_seconds: Some(seconds),
                    ..new_phase(graph, 1, "late")
                })
                .await,
            &deadline_below_one("late", seconds),
            "create: a deadline below 1 second",
        );
    }
    constraint_exactly(
        CASE,
        store
            .create_phase(&StepGraphPhase {
                judge_model: Some("m".to_owned()),
                deadline_seconds: Some(0),
                ..new_phase(graph, 1, "late")
            })
            .await,
        &judge_model_without_agent("late"),
        "create: the judge rule first",
    );
    let late = store
        .create_phase(&StepGraphPhase {
            deadline_seconds: Some(1),
            ..new_phase(graph, 1, "late")
        })
        .await
        .expect(CASE);
    assert_eq!(
        late.deadline_seconds,
        Some(1),
        "{CASE}: create answers the deadline"
    );
    assert_eq!(
        store
            .phases(graph)
            .await
            .expect(CASE)
            .iter()
            .map(|phase| (phase.name.as_str(), phase.deadline_seconds))
            .collect::<Vec<_>>(),
        [("plan", None), ("late", Some(1))],
        "{CASE}: phases reads the deadline back, and no refused create wrote a row"
    );

    let body = body_now(CASE, store, graph).await;
    let mut zero = body.clone();
    zero.nodes[0].phase.deadline_seconds = Some(0);
    constraint_exactly(
        CASE,
        store.replace_graph(graph, body.graph.revision, zero).await,
        &deadline_below_one("plan", 0),
        "replace: a kept node's deadline of 0",
    );
    assert_eq!(
        body_now(CASE, store, graph).await,
        body,
        "{CASE}: the refused replace wrote nothing"
    );
    let mut long = body.clone();
    long.nodes[0].phase.deadline_seconds = Some(7200);
    let answer = applied(
        CASE,
        store
            .replace_graph(graph, body.graph.revision, long)
            .await
            .expect(CASE),
    );
    assert_eq!(
        answer.nodes[0].phase.deadline_seconds,
        Some(7200),
        "{CASE}: replace answers the deadline"
    );
    assert_eq!(
        body_now(CASE, store, graph).await,
        answer,
        "{CASE}: graph_body reads the deadline back"
    );
}

/// MOD-141 M2 D2: a judge agent that names no row is refused on both writers, in its place:
/// the personas first, then the planner and integrate agents, then the judge, then the
/// candidates; nothing is written.
pub(super) async fn a_phase_naming_no_judge_agent_is_refused<S: WriteStore>(store: &S) {
    const CASE: &str = "a_phase_naming_no_judge_agent_is_refused";
    let before = store.phases(ids::GRAPH_HTUI_FEAT).await.expect(CASE);
    let ghost = AgentId::new();
    constraint_exactly(
        CASE,
        store
            .create_phase(&StepGraphPhase {
                judge_agent_id: Some(ghost),
                ..new_phase(ids::GRAPH_HTUI_FEAT, 9, "ghostly")
            })
            .await,
        &references_no_row("step_graph_phase.judge_agent_id", ghost, "agent"),
        "create: an unknown judge agent",
    );
    constraint_exactly(
        CASE,
        store
            .create_phase(&StepGraphPhase {
                split: Split::Divide,
                integrate_agent_id: Some(ghost),
                judge_agent_id: Some(AgentId::new()),
                ..new_phase(ids::GRAPH_HTUI_FEAT, 9, "ghostly")
            })
            .await,
        &references_no_row("step_graph_phase.integrate_agent_id", ghost, "agent"),
        "create: the integrate agent before the judge",
    );
    let persona = PersonaId::new();
    constraint_exactly(
        CASE,
        store
            .create_phase(&StepGraphPhase {
                persona_id: Some(persona),
                judge_agent_id: Some(ghost),
                ..new_phase(ids::GRAPH_HTUI_FEAT, 9, "ghostly")
            })
            .await,
        &references_no_row("step_graph_phase.persona_id", persona, "persona"),
        "create: the personas before the judge",
    );
    assert_eq!(
        store.phases(ids::GRAPH_HTUI_FEAT).await.expect(CASE),
        before,
        "{CASE}: no refused create wrote a row"
    );

    let (graph, phases) = scratch_graph(CASE, store, "ghost-judge", &["plan", "build"]).await;
    let body = body_now(CASE, store, graph).await;
    let mut ghosted = body.clone();
    ghosted.nodes[0].phase.judge_agent_id = Some(ghost);
    ghosted.nodes[0].agents = vec![candidate(phases[0].id, 0, AgentId::new())];
    constraint_exactly(
        CASE,
        store
            .replace_graph(graph, body.graph.revision, ghosted)
            .await,
        &references_no_row("step_graph_phase.judge_agent_id", ghost, "agent"),
        "replace: the judge before the candidates",
    );
    assert_eq!(
        body_now(CASE, store, graph).await,
        body,
        "{CASE}: the refused replace wrote nothing"
    );
}

/// MOD-137 D10 (review R1 B-L4): a kept node's candidates and parts are replaced wholesale, so
/// rows the new body puts at other positions leave none of the old positions behind.
pub(super) async fn replace_graph_replaces_candidates_and_parts_by_position<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "replace_graph_replaces_candidates_and_parts_by_position";
    let (graph, phases) = scratch_graph(CASE, store, "reslotted", &["split"]).await;
    let split = phases[0].id;
    let mut body = body_now(CASE, store, graph).await;
    body.nodes[0].phase.split = Split::Divide;
    body.nodes[0].agents = vec![
        candidate(split, 0, ids::AGENT_CLAUDE),
        candidate(split, 1, ids::AGENT_AGY),
    ];
    body.nodes[0].parts = vec![part_row(split, 0, "core"), part_row(split, 1, "docs")];
    let first = applied(
        CASE,
        store
            .replace_graph(graph, body.graph.revision, body)
            .await
            .expect(CASE),
    );
    assert_eq!(
        (first.nodes[0].agents.len(), first.nodes[0].parts.len()),
        (2, 2),
        "{CASE}: the first body's rows"
    );

    let mut moved = first.clone();
    moved.nodes[0].agents = vec![candidate(split, 5, ids::AGENT_AGY)];
    moved.nodes[0].parts = vec![part_row(split, 7, "core")];
    let answer = applied(
        CASE,
        store
            .replace_graph(graph, first.graph.revision, moved)
            .await
            .expect(CASE),
    );
    assert_eq!(
        answer.nodes[0].agents,
        vec![candidate(split, 5, ids::AGENT_AGY)],
        "{CASE}: only the new candidate slot"
    );
    assert_eq!(
        answer.nodes[0].parts,
        vec![part_row(split, 7, "core")],
        "{CASE}: only the new part slot"
    );
    assert_eq!(
        store.phase_parts(split).await.expect(CASE),
        vec![part_row(split, 7, "core")],
        "{CASE}: phase_parts agrees"
    );
    assert_eq!(
        body_now(CASE, store, graph).await,
        answer,
        "{CASE}: graph_body agrees"
    );
}

// MOD-146: the project type registry (plan D3-D5, D7)

/// MOD-146 plan D3, D5: the registry is ANA-35 §7.4's six built-ins in slug byte order, as
/// `seed::PROJECT_TYPES` spells them. The Postgres pin in `tests/migrations.rs` checks the
/// migration's rows against the same constant.
pub(super) async fn project_types_are_the_six_builtins<S: WriteStore>(store: &S) {
    const CASE: &str = "project_types_are_the_six_builtins";
    let rows = store.project_types().await.expect(CASE);
    assert_eq!(
        rows.iter().map(|row| row.slug.as_str()).collect::<Vec<_>>(),
        [
            "docs",
            "general",
            "ops",
            "research",
            "software",
            "workspace"
        ],
        "{CASE}: the six built-ins, in slug byte order"
    );
    assert_eq!(
        rows.len(),
        PROJECT_TYPES.len(),
        "{CASE}: one row per built-in"
    );
    for (row, builtin) in rows.iter().zip(PROJECT_TYPES.iter()) {
        assert_eq!(
            (
                row.slug.as_str(),
                row.name.as_str(),
                row.description.as_str(),
                row.coding,
                row.selectable,
            ),
            (
                builtin.slug,
                builtin.name,
                builtin.description,
                builtin.coding,
                builtin.selectable,
            ),
            "{CASE}: `{}` is `seed::PROJECT_TYPES`' row",
            builtin.slug
        );
        assert!(row.builtin, "{CASE}: `{}` is a built-in", row.slug);
        assert_eq!(
            (&row.seed, row.seed_version, row.created_by),
            (&None, 1, None),
            "{CASE}: `{}` carries no recipe, version 1 and no author",
            row.slug
        );
        assert_eq!(
            row.created_at, row.updated_at,
            "{CASE}: `{}` was never edited",
            row.slug
        );
    }
    assert_eq!(
        rows.iter()
            .filter(|row| row.coding)
            .map(|row| row.slug.as_str())
            .collect::<Vec<_>>(),
        ["software"],
        "{CASE}: software alone is a coding type"
    );
    assert_eq!(
        rows.iter()
            .filter(|row| !row.selectable)
            .map(|row| row.slug.as_str())
            .collect::<Vec<_>>(),
        ["workspace"],
        "{CASE}: workspace alone is not offered for a new project"
    );
    assert_eq!(
        store.project_types().await.expect(CASE),
        rows,
        "{CASE}: a second read answers the same rows"
    );
}

/// MOD-146 plan D4: `NewProject` has no type, so a created project is `DEFAULT_PROJECT_TYPE`,
/// reads back so and keeps it through an edit; the demo projects are `software` too.
pub(super) async fn a_new_project_is_software<S: WriteStore>(store: &S) {
    const CASE: &str = "a_new_project_is_software";
    for id in [ids::PROJECT_HTUI, ids::PROJECT_AGY, ids::PROJECT_VULKAN] {
        let project = store
            .project(id)
            .await
            .expect(CASE)
            .unwrap_or_else(|| panic!("{CASE}: the demo project {id:?} exists"));
        assert_eq!(
            project.project_type, DEFAULT_PROJECT_TYPE,
            "{CASE}: the demo project `{}` is software",
            project.slug
        );
    }

    let created = store
        .create_project(new_project("typed"))
        .await
        .expect(CASE);
    assert_eq!(
        created.project_type, DEFAULT_PROJECT_TYPE,
        "{CASE}: the created row answers the default type"
    );
    let read = store
        .project(created.id)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the created project reads back"));
    assert_eq!(
        read.project_type, DEFAULT_PROJECT_TYPE,
        "{CASE}: the created project reads back as the default type"
    );

    let edited = applied(
        CASE,
        store
            .update_project(
                created.id,
                created.updated_at,
                ProjectPatch {
                    name: Some("Typed".to_owned()),
                    ..ProjectPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(edited.name, "Typed", "{CASE}: the edit applied");
    assert_eq!(
        edited.project_type, DEFAULT_PROJECT_TYPE,
        "{CASE}: an edit keeps the type"
    );

    let types = store.project_types().await.expect(CASE);
    let default = types
        .iter()
        .find(|row| row.slug == DEFAULT_PROJECT_TYPE)
        .unwrap_or_else(|| panic!("{CASE}: the default type is a registry row"));
    assert!(
        default.selectable && default.coding,
        "{CASE}: the default type is selectable and coding"
    );
}

/// Plan D6: a create inserts an `active` row at version 1, stamped once (plan D3), and its
/// revision 1 with reason `created`, written by `created_by` on `box_id`. The text arrives
/// trimmed (plan D5).
pub(super) async fn memory_create_writes_the_row_and_revision_1<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_create_writes_the_row_and_revision_1";

    let new = memory_new(
        CASE,
        MemoryKind::Gotcha,
        "  Build cache ",
        "Clear target/ when the disk fills.",
    );
    let id = new.id;
    let row = store
        .create_memory_entry(ids::PROJECT_HTUI, new)
        .await
        .expect(CASE);
    assert_eq!(
        (
            row.id,
            row.project_id,
            row.kind,
            row.subject.as_str(),
            row.body.as_str(),
            row.state,
            row.version,
            row.superseded_by,
            row.created_by,
        ),
        (
            id,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "Build cache",
            "Clear target/ when the disk fills.",
            MemoryState::Active,
            1,
            None,
            ids::USER,
        ),
        "{CASE}: the row is the request, live at version 1"
    );
    assert_eq!(
        (row.confirmed_at, row.updated_at),
        (row.created_at, row.created_at),
        "{CASE}: a create stamps confirmed_at, created_at and updated_at at once (plan D3)"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![row.clone()],
        "{CASE}: the list reads the row back as the create returned it"
    );
    assert_eq!(
        memory_history(CASE, store, id).await,
        vec![MemoryRevision {
            entry_id: id,
            version: 1,
            kind: MemoryKind::Gotcha,
            subject: "Build cache".to_owned(),
            body: "Clear target/ when the disk fills.".to_owned(),
            state: MemoryState::Active,
            author_id: Some(ids::USER),
            box_id: Some(ids::BOX),
            reason: "created".to_owned(),
            created_at: row.created_at,
        }],
        "{CASE}: revision 1 is the row as created"
    );
}

/// Plan D6: the list is in `(updated_at DESC, id)` order, `None` is every state, a state list
/// filters, an empty list is no row, and another or an unknown project lists nothing.
pub(super) async fn memory_list_orders_by_updated_at_and_filters_by_state<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "memory_list_orders_by_updated_at_and_filters_by_state";

    let a = memory_create(CASE, store, ids::PROJECT_HTUI, "Alpha", "The first entry.").await;
    let b = memory_create(CASE, store, ids::PROJECT_HTUI, "Bravo", "The second entry.").await;
    let c = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Charlie",
        "The third entry.",
    )
    .await;
    let b = memory_updated(
        CASE,
        store
            .retire_memory_entry(b.id, 1, ids::USER, Some(ids::BOX))
            .await
            .expect(CASE),
    );

    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![b.clone(), c.clone(), a.clone()],
        "{CASE}: every state, the latest write first"
    );
    assert_eq!(
        memory_list(
            CASE,
            store,
            ids::PROJECT_HTUI,
            Some(vec![MemoryState::Active])
        )
        .await,
        vec![c.clone(), a.clone()],
        "{CASE}: only the active entries"
    );
    assert_eq!(
        memory_list(
            CASE,
            store,
            ids::PROJECT_HTUI,
            Some(vec![MemoryState::Retired])
        )
        .await,
        vec![b.clone()],
        "{CASE}: only the retired entry"
    );
    assert_eq!(
        memory_list(
            CASE,
            store,
            ids::PROJECT_HTUI,
            Some(MemoryState::ALL.to_vec())
        )
        .await,
        vec![b, c, a],
        "{CASE}: every state named is every state"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, Some(Vec::new())).await,
        Vec::new(),
        "{CASE}: an empty state list matches no row"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_AGY, None).await,
        Vec::new(),
        "{CASE}: another project's list is its own"
    );
    assert_eq!(
        store
            .memory_entries(ProjectId::new(), None)
            .await
            .expect(CASE),
        Some(Vec::new()),
        "{CASE}: an unknown project lists nothing, and is not \"not available here\""
    );
}

/// Plan D3, D6: an amend is a compare-and-set that keeps the state, moves the patched columns
/// only, re-stamps `confirmed_at` and writes revision `v + 1`. A stale token answers `Diverged`
/// with the ancestor and writes nothing; an empty patch re-confirms; a token newer than the head
/// is `NotFound`.
pub(super) async fn memory_amend_is_cas_restamps_and_writes_a_revision<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_amend_is_cas_restamps_and_writes_a_revision";

    let before = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Release train",
        "Ship on Tuesdays.",
    )
    .await;
    let head = memory_updated(
        CASE,
        store
            .amend_memory_entry(
                before.id,
                1,
                memory_patch(CASE, None, Some("Ship on Thursdays.")),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            head.version,
            head.body.as_str(),
            head.subject.as_str(),
            head.kind,
            head.state,
            head.superseded_by,
            head.created_at,
        ),
        (
            2,
            "Ship on Thursdays.",
            before.subject.as_str(),
            before.kind,
            MemoryState::Active,
            None,
            before.created_at,
        ),
        "{CASE}: the body moved, nothing else did, and the version went up by one"
    );
    assert!(
        head.confirmed_at > before.confirmed_at,
        "{CASE}: an amend re-stamps confirmed_at (plan D3)"
    );
    assert!(
        head.confirmed_at <= head.updated_at,
        "{CASE}: after an amend confirmed_at is at or before updated_at, never after (Postgres \
         stamps the two from different clocks; blueprint P-15)"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![head.clone()],
        "{CASE}: the head reads back as returned"
    );
    let history = memory_history(CASE, store, before.id).await;
    assert_eq!(
        memory_history_view(&history),
        vec![
            (1, "created", MemoryState::Active, "Ship on Tuesdays."),
            (2, "amended", MemoryState::Active, "Ship on Thursdays."),
        ],
        "{CASE}: revisions 1 and 2"
    );

    assert_eq!(
        store
            .amend_memory_entry(
                before.id,
                1,
                memory_patch(CASE, None, Some("Ship on Fridays.")),
            )
            .await
            .expect(CASE),
        MemoryUpdate::Diverged {
            head: head.clone(),
            ancestor: history[0].clone(),
        },
        "{CASE}: a stale token answers the head and the revision it edited from"
    );
    assert_eq!(
        memory_history(CASE, store, before.id).await,
        history,
        "{CASE}: a divergence writes no revision"
    );

    let again = memory_updated(
        CASE,
        store
            .amend_memory_entry(before.id, 2, memory_patch(CASE, None, None))
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            again.version,
            again.subject.as_str(),
            again.body.as_str(),
            again.kind,
            again.state,
        ),
        (
            3,
            head.subject.as_str(),
            head.body.as_str(),
            head.kind,
            MemoryState::Active,
        ),
        "{CASE}: an empty patch keeps the text and moves the version"
    );
    assert!(
        again.confirmed_at > head.confirmed_at,
        "{CASE}: an empty patch re-confirms the entry (plan D3)"
    );

    let renamed = memory_updated(
        CASE,
        store
            .amend_memory_entry(
                before.id,
                3,
                MemoryPatch {
                    kind: Some(MemoryKind::Decision),
                    ..memory_patch(CASE, Some("Release cadence"), None)
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            renamed.version,
            renamed.kind,
            renamed.subject.as_str(),
            renamed.body.as_str(),
        ),
        (
            4,
            MemoryKind::Decision,
            "Release cadence",
            "Ship on Thursdays."
        ),
        "{CASE}: the kind and the subject move, the body stays"
    );
    assert_eq!(
        memory_history_view(&memory_history(CASE, store, before.id).await),
        vec![
            (1, "created", MemoryState::Active, "Ship on Tuesdays."),
            (2, "amended", MemoryState::Active, "Ship on Thursdays."),
            (3, "amended", MemoryState::Active, "Ship on Thursdays."),
            (4, "amended", MemoryState::Active, "Ship on Thursdays."),
        ],
        "{CASE}: one revision per landed amend"
    );

    not_found_on(
        CASE,
        store
            .amend_memory_entry(before.id, 9, memory_patch(CASE, None, Some("Never.")))
            .await,
        "memory_entry_revision",
        "a token newer than the head",
    );
}

/// Plan D3, D6: retire moves a live entry to `retired` once, leaves `confirmed_at`, and closes
/// the entry: a second retire and an amend are refused. A stale token is a divergence before it
/// is a refusal.
pub(super) async fn memory_retire_closes_the_entry_once<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_retire_closes_the_entry_once";

    let entry = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Store seam",
        "Every backend implements WriteStore.",
    )
    .await;
    let retired = memory_updated(
        CASE,
        store
            .retire_memory_entry(entry.id, 1, ids::USER, Some(ids::BOX))
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            retired.state,
            retired.version,
            retired.confirmed_at,
            retired.subject.as_str(),
            retired.body.as_str(),
        ),
        (
            MemoryState::Retired,
            2,
            entry.confirmed_at,
            entry.subject.as_str(),
            entry.body.as_str(),
        ),
        "{CASE}: retired at version 2, confirmed_at and the text untouched (plan D3)"
    );
    let history = memory_history(CASE, store, entry.id).await;
    assert_eq!(
        memory_history_view(&history),
        vec![
            (1, "created", MemoryState::Active, entry.body.as_str()),
            (2, "retired", MemoryState::Retired, entry.body.as_str()),
        ],
        "{CASE}: the retire wrote a `retired` revision"
    );
    assert_eq!(
        (history[1].author_id, history[1].box_id),
        (Some(ids::USER), Some(ids::BOX)),
        "{CASE}: the retire's revision names its author and box"
    );

    let closed = Err(StoreError::Constraint(memory_entry_closed(
        entry.id,
        MemoryState::Retired,
    )));
    assert_eq!(
        store
            .retire_memory_entry(entry.id, 2, ids::USER, Some(ids::BOX))
            .await,
        closed,
        "{CASE}: a second retire is refused"
    );
    assert_eq!(
        store
            .amend_memory_entry(entry.id, 2, memory_patch(CASE, None, Some("Revived.")))
            .await,
        closed,
        "{CASE}: a retired entry is not amended"
    );
    assert_eq!(
        store
            .retire_memory_entry(entry.id, 1, ids::USER, Some(ids::BOX))
            .await
            .expect(CASE),
        MemoryUpdate::Diverged {
            head: retired.clone(),
            ancestor: history[0].clone(),
        },
        "{CASE}: a stale token diverges before the closed state is looked at"
    );
    assert_eq!(
        memory_history(CASE, store, entry.id).await,
        history,
        "{CASE}: no refusal wrote a revision"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![retired],
        "{CASE}: no refusal moved the row"
    );
}

/// Plan D4: one live entry per subject per project, compared case-insensitively after trimming.
/// A clashing create or amend is refused naming the live holder's subject and id, and writes
/// nothing; another project, and an entry's own subject, do not clash.
pub(super) async fn memory_subject_clash_is_refused_case_and_space_folded<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "memory_subject_clash_is_refused_case_and_space_folded";

    let a = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Build cache",
        "Clear target/ when the disk fills.",
    )
    .await;
    let taken = Err(StoreError::Constraint(memory_subject_taken(
        "Build cache",
        a.id,
    )));

    let clash = memory_new(CASE, MemoryKind::Lesson, " build CACHE ", "A second say.");
    let clash_id = clash.id;
    assert_eq!(
        store.create_memory_entry(ids::PROJECT_HTUI, clash).await,
        taken,
        "{CASE}: a create whose folded subject is live is refused, naming the holder"
    );
    assert_eq!(
        memory_history(CASE, store, clash_id).await,
        Vec::new(),
        "{CASE}: the refused create wrote no revision"
    );

    let b = memory_create(CASE, store, ids::PROJECT_HTUI, "Other", "Something else.").await;
    assert_eq!(
        store
            .amend_memory_entry(b.id, 1, memory_patch(CASE, Some("BUILD cache"), None))
            .await
            .map(|outcome| memory_updated(CASE, outcome)),
        taken,
        "{CASE}: an amend onto a live subject is refused, naming the holder"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![b.clone(), a.clone()],
        "{CASE}: no refusal wrote a row"
    );
    assert_eq!(
        memory_history(CASE, store, b.id).await.len(),
        1,
        "{CASE}: the refused amend wrote no revision"
    );

    let elsewhere = memory_create(
        CASE,
        store,
        ids::PROJECT_AGY,
        "Build cache",
        "Another project's cache.",
    )
    .await;
    assert_eq!(
        (elsewhere.project_id, elsewhere.state),
        (ids::PROJECT_AGY, MemoryState::Active),
        "{CASE}: a subject is per project"
    );

    let own = memory_updated(
        CASE,
        store
            .amend_memory_entry(a.id, 1, memory_patch(CASE, Some("build cache"), None))
            .await
            .expect(CASE),
    );
    assert_eq!(
        (own.version, own.subject.as_str()),
        (2, "build cache"),
        "{CASE}: an entry's own subject never clashes with itself"
    );
}

/// Plan D4: the live-subject rule covers `active | suspect` only, so a retired subject is free.
pub(super) async fn memory_retired_subject_can_be_reused<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_retired_subject_can_be_reused";

    let first = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Flaky test",
        "Retry it once.",
    )
    .await;
    let first = memory_updated(
        CASE,
        store
            .retire_memory_entry(first.id, 1, ids::USER, Some(ids::BOX))
            .await
            .expect(CASE),
    );
    let second = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "flaky test",
        "Run it with one test thread.",
    )
    .await;
    assert_eq!(
        memory_list(
            CASE,
            store,
            ids::PROJECT_HTUI,
            Some(vec![MemoryState::Active])
        )
        .await,
        vec![second.clone()],
        "{CASE}: only the reuse is live"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![second, first],
        "{CASE}: the retired entry stays, as it was"
    );
}

/// Plan D4 "replace", D6: a supersede moves the old entry to `superseded` naming the new one,
/// with a `superseded` revision by the new entry's author, and creates the new entry live in the
/// old one's project, in one step. The new subject may reuse the old one, or differ.
pub(super) async fn memory_supersede_replaces_in_one_step<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_supersede_replaces_in_one_step";

    let a = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Default branch",
        "The default branch is main.",
    )
    .await;
    // No box on the new entry where the old one has the fixture box: the old entry's
    // `superseded` revision must take `new.box_id`, not its own (blueprint §1). One fixture
    // user exists, so the author half cannot be told apart.
    let n = NewMemoryEntry {
        box_id: None,
        ..memory_new(
            CASE,
            MemoryKind::Decision,
            "Default branch",
            "The default branch is trunk.",
        )
    };
    let n_id = n.id;
    let (old, new) = memory_superseded(
        CASE,
        store.supersede_memory_entry(a.id, 1, n).await.expect(CASE),
    );
    assert_eq!(
        (
            old.id,
            old.state,
            old.superseded_by,
            old.version,
            old.confirmed_at,
            old.subject.as_str(),
            old.body.as_str(),
        ),
        (
            a.id,
            MemoryState::Superseded,
            Some(n_id),
            2,
            a.confirmed_at,
            a.subject.as_str(),
            a.body.as_str(),
        ),
        "{CASE}: the old entry is superseded by the new one, its text and stamp untouched"
    );
    assert_eq!(
        (
            new.id,
            new.project_id,
            new.kind,
            new.state,
            new.version,
            new.subject.as_str(),
            new.body.as_str(),
            new.superseded_by,
            new.created_by,
        ),
        (
            n_id,
            ids::PROJECT_HTUI,
            MemoryKind::Decision,
            MemoryState::Active,
            1,
            "Default branch",
            "The default branch is trunk.",
            None,
            ids::USER,
        ),
        "{CASE}: the new entry is live at version 1 in the old one's project"
    );
    assert_eq!(
        new.confirmed_at, new.created_at,
        "{CASE}: the new entry is stamped as a create stamps one"
    );

    let old_history = memory_history(CASE, store, a.id).await;
    assert_eq!(
        memory_history_view(&old_history),
        vec![
            (1, "created", MemoryState::Active, a.body.as_str()),
            (2, "superseded", MemoryState::Superseded, a.body.as_str()),
        ],
        "{CASE}: the old entry's history ends in a `superseded` revision"
    );
    assert_eq!(
        (old_history[1].author_id, old_history[1].box_id),
        (Some(ids::USER), None),
        "{CASE}: the new entry's author and box write the old entry's revision"
    );
    assert_eq!(
        memory_history_view(&memory_history(CASE, store, n_id).await),
        vec![(1, "created", MemoryState::Active, new.body.as_str())],
        "{CASE}: the new entry has its revision 1"
    );
    assert_eq!(
        memory_list(
            CASE,
            store,
            ids::PROJECT_HTUI,
            Some(vec![MemoryState::Active])
        )
        .await,
        vec![new.clone()],
        "{CASE}: only the new entry is live"
    );
    assert_eq!(
        memory_list(
            CASE,
            store,
            ids::PROJECT_HTUI,
            Some(vec![MemoryState::Superseded])
        )
        .await,
        vec![old],
        "{CASE}: the old entry reads back as returned"
    );

    let m = memory_new(
        CASE,
        MemoryKind::Decision,
        "Mainline branch",
        "Trunk is the mainline.",
    );
    let m_id = m.id;
    let (old, newer) = memory_superseded(
        CASE,
        store.supersede_memory_entry(n_id, 1, m).await.expect(CASE),
    );
    assert_eq!(
        (
            old.state,
            old.superseded_by,
            newer.id,
            newer.subject.as_str()
        ),
        (MemoryState::Superseded, Some(m_id), m_id, "Mainline branch"),
        "{CASE}: the new subject may differ from the old one"
    );
    assert_eq!(
        memory_list(
            CASE,
            store,
            ids::PROJECT_HTUI,
            Some(vec![MemoryState::Active])
        )
        .await,
        vec![newer],
        "{CASE}: the chain has one live entry"
    );
}

/// After a refused supersede of `old` (`what` names it): `old`'s revisions are still
/// `old_history` and the project's active entries are still `active`, in order.
pub(super) async fn memory_supersede_wrote_nothing<S: ReadStore>(
    case: &str,
    store: &S,
    what: &str,
    old: MemoryEntryId,
    old_history: &[MemoryRevision],
    active: &[MemoryEntry],
) {
    assert_eq!(
        memory_history(case, store, old).await,
        old_history,
        "{case}: {what} left the old entry's history"
    );
    assert_eq!(
        memory_list(
            case,
            store,
            ids::PROJECT_HTUI,
            Some(vec![MemoryState::Active])
        )
        .await,
        active,
        "{case}: {what} left the active list"
    );
}

/// Plan D6: a supersede is refused whole. A stale token answers `Diverged` and writes nothing,
/// the new entry included; a closed old entry, a new subject that a third live entry holds, a
/// new id that is the old entry's own or a third entry's, and a `created_by` or `box_id` that
/// names no row are `Constraint`; an unknown old entry is `NotFound`.
pub(super) async fn memory_supersede_refuses_stale_closed_and_clashing<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_supersede_refuses_stale_closed_and_clashing";

    let a = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Lint gate",
        "Clippy runs with -D warnings.",
    )
    .await;
    let a = memory_updated(
        CASE,
        store
            .amend_memory_entry(
                a.id,
                1,
                memory_patch(
                    CASE,
                    None,
                    Some("Clippy runs with -D warnings, featureless too."),
                ),
            )
            .await
            .expect(CASE),
    );
    let a_history = memory_history(CASE, store, a.id).await;

    let stale = memory_new(CASE, MemoryKind::Fact, "Lint gate", "Clippy is optional.");
    let stale_id = stale.id;
    assert_eq!(
        store
            .supersede_memory_entry(a.id, 1, stale)
            .await
            .expect(CASE),
        MemorySupersede::Diverged {
            head: a.clone(),
            ancestor: a_history[0].clone(),
        },
        "{CASE}: a stale token answers the head and the revision it edited from"
    );
    assert_eq!(
        memory_history(CASE, store, stale_id).await,
        Vec::new(),
        "{CASE}: a divergence wrote no new entry"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![a.clone()],
        "{CASE}: a divergence moved nothing"
    );

    let r = memory_create(CASE, store, ids::PROJECT_HTUI, "Old lint", "Rustfmt only.").await;
    memory_updated(
        CASE,
        store
            .retire_memory_entry(r.id, 1, ids::USER, Some(ids::BOX))
            .await
            .expect(CASE),
    );
    assert_eq!(
        store
            .supersede_memory_entry(
                r.id,
                2,
                memory_new(CASE, MemoryKind::Fact, "New lint", "Rustfmt and clippy."),
            )
            .await,
        Err(StoreError::Constraint(memory_entry_closed(
            r.id,
            MemoryState::Retired
        ))),
        "{CASE}: a retired entry is not superseded"
    );

    let c = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Disk budget",
        "Keep 20 GB free.",
    )
    .await;
    let clash = memory_new(CASE, MemoryKind::Fact, "disk BUDGET", "Keep 50 GB free.");
    let clash_id = clash.id;
    assert_eq!(
        store.supersede_memory_entry(a.id, 2, clash).await,
        Err(StoreError::Constraint(memory_subject_taken(
            "Disk budget",
            c.id
        ))),
        "{CASE}: a new subject a third live entry holds is refused, naming it"
    );
    assert_eq!(
        memory_history(CASE, store, a.id).await,
        a_history,
        "{CASE}: the refused supersede left the old entry's history"
    );
    assert_eq!(
        memory_history(CASE, store, clash_id).await,
        Vec::new(),
        "{CASE}: the refused supersede wrote no new entry"
    );
    assert_eq!(
        memory_list(
            CASE,
            store,
            ids::PROJECT_HTUI,
            Some(vec![MemoryState::Active])
        )
        .await,
        vec![c.clone(), a.clone()],
        "{CASE}: the old entry is still live, as it was"
    );
    let active = vec![c.clone(), a.clone()];
    let c_history = memory_history(CASE, store, c.id).await;

    let own_id = NewMemoryEntry {
        id: a.id,
        ..memory_new(
            CASE,
            MemoryKind::Fact,
            "Lint rules",
            "Same id as the old entry.",
        )
    };
    assert_eq!(
        store.supersede_memory_entry(a.id, 2, own_id).await,
        Err(StoreError::Constraint(already_exists("memory_entry", a.id))),
        "{CASE}: a new entry under the old entry's own id is a duplicate id"
    );
    memory_supersede_wrote_nothing(
        CASE,
        store,
        "the own-id supersede",
        a.id,
        &a_history,
        &active,
    )
    .await;

    let third_id = NewMemoryEntry {
        id: c.id,
        ..memory_new(CASE, MemoryKind::Fact, "Lint rules", "A third entry's id.")
    };
    assert_eq!(
        store.supersede_memory_entry(a.id, 2, third_id).await,
        Err(StoreError::Constraint(already_exists("memory_entry", c.id))),
        "{CASE}: a new entry under a third entry's id is a duplicate id"
    );
    memory_supersede_wrote_nothing(
        CASE,
        store,
        "the third-id supersede",
        a.id,
        &a_history,
        &active,
    )
    .await;
    assert_eq!(
        memory_history(CASE, store, c.id).await,
        c_history,
        "{CASE}: the third-id supersede left the third entry's history"
    );

    let stranger = NewMemoryEntry {
        created_by: UserId::new(),
        ..memory_new(CASE, MemoryKind::Fact, "Lint rules", "Nobody wrote this.")
    };
    let stranger_id = stranger.id;
    assert!(
        matches!(
            store.supersede_memory_entry(a.id, 2, stranger).await,
            Err(StoreError::Constraint(_))
        ),
        "{CASE}: a supersede by a created_by that names no user is a Constraint"
    );
    memory_supersede_wrote_nothing(
        CASE,
        store,
        "the stranger's supersede",
        a.id,
        &a_history,
        &active,
    )
    .await;
    assert_eq!(
        memory_history(CASE, store, stranger_id).await,
        Vec::new(),
        "{CASE}: the stranger's supersede wrote no new entry"
    );

    let boxless = NewMemoryEntry {
        box_id: Some(BoxId::new()),
        ..memory_new(CASE, MemoryKind::Fact, "Lint rules", "No such box.")
    };
    let boxless_id = boxless.id;
    assert!(
        matches!(
            store.supersede_memory_entry(a.id, 2, boxless).await,
            Err(StoreError::Constraint(_))
        ),
        "{CASE}: a supersede on a box_id that names no box is a Constraint"
    );
    memory_supersede_wrote_nothing(
        CASE,
        store,
        "the boxless supersede",
        a.id,
        &a_history,
        &active,
    )
    .await;
    assert_eq!(
        memory_history(CASE, store, boxless_id).await,
        Vec::new(),
        "{CASE}: the boxless supersede wrote no new entry"
    );

    let replacement = memory_new(CASE, MemoryKind::Fact, "Lint gate", "Clippy, twice.");
    memory_superseded(
        CASE,
        store
            .supersede_memory_entry(a.id, 2, replacement)
            .await
            .expect(CASE),
    );
    assert_eq!(
        store
            .supersede_memory_entry(
                a.id,
                3,
                memory_new(CASE, MemoryKind::Fact, "Lint gate v3", "Clippy, thrice."),
            )
            .await,
        Err(StoreError::Constraint(memory_entry_closed(
            a.id,
            MemoryState::Superseded
        ))),
        "{CASE}: a superseded entry is not superseded again"
    );

    not_found_on(
        CASE,
        store
            .supersede_memory_entry(
                MemoryEntryId::new(),
                1,
                memory_new(CASE, MemoryKind::Fact, "Orphan", "No old entry."),
            )
            .await,
        "memory_entry",
        "an unknown old entry",
    );
}

/// Plan D6: an unknown project or entry is `NotFound`, an unknown entry's history is empty (not
/// "not available here"), and a duplicate id or an author or box that names no row is
/// `Constraint` (a duplicate id in `already_exists`'s text on every store). No refusal writes.
pub(super) async fn memory_unknown_rows_and_authors_are_refused<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_unknown_rows_and_authors_are_refused";

    not_found_on(
        CASE,
        store
            .create_memory_entry(
                ProjectId::new(),
                memory_new(CASE, MemoryKind::Fact, "Nowhere", "No such project."),
            )
            .await,
        "project",
        "a create in an unknown project",
    );
    not_found_on(
        CASE,
        store
            .amend_memory_entry(
                MemoryEntryId::new(),
                1,
                memory_patch(CASE, None, Some("No such entry.")),
            )
            .await,
        "memory_entry",
        "an amend of an unknown entry",
    );
    not_found_on(
        CASE,
        store
            .retire_memory_entry(MemoryEntryId::new(), 1, ids::USER, Some(ids::BOX))
            .await,
        "memory_entry",
        "a retire of an unknown entry",
    );
    assert_eq!(
        store
            .memory_revisions(MemoryEntryId::new())
            .await
            .expect(CASE),
        Some(Vec::new()),
        "{CASE}: an unknown entry has no revisions"
    );

    let entry = memory_create(CASE, store, ids::PROJECT_HTUI, "Owner", "The one entry.").await;
    let duplicate = NewMemoryEntry {
        id: entry.id,
        ..memory_new(
            CASE,
            MemoryKind::Fact,
            "Duplicate",
            "Same id, other subject.",
        )
    };
    assert_eq!(
        store
            .create_memory_entry(ids::PROJECT_HTUI, duplicate)
            .await,
        Err(StoreError::Constraint(already_exists(
            "memory_entry",
            entry.id
        ))),
        "{CASE}: a duplicate id is refused with the same text on every store"
    );
    let stranger = NewMemoryEntry {
        created_by: UserId::new(),
        ..memory_new(CASE, MemoryKind::Fact, "Stranger", "Nobody wrote this.")
    };
    assert!(
        matches!(
            store.create_memory_entry(ids::PROJECT_HTUI, stranger).await,
            Err(StoreError::Constraint(_))
        ),
        "{CASE}: a created_by that names no user is a Constraint"
    );
    let boxless = NewMemoryEntry {
        box_id: Some(BoxId::new()),
        ..memory_new(CASE, MemoryKind::Fact, "Boxless", "No such box.")
    };
    assert!(
        matches!(
            store.create_memory_entry(ids::PROJECT_HTUI, boxless).await,
            Err(StoreError::Constraint(_))
        ),
        "{CASE}: a box_id that names no box is a Constraint"
    );
    let nil_author = MemoryPatch {
        author_id: UserId::default(),
        ..memory_patch(CASE, None, Some("By nobody."))
    };
    assert!(
        matches!(
            store.amend_memory_entry(entry.id, 1, nil_author).await,
            Err(StoreError::Constraint(_))
        ),
        "{CASE}: an amend by an author that names no user is a Constraint"
    );
    let boxless_amend = MemoryPatch {
        box_id: Some(BoxId::new()),
        ..memory_patch(CASE, None, Some("On no box."))
    };
    assert!(
        matches!(
            store.amend_memory_entry(entry.id, 1, boxless_amend).await,
            Err(StoreError::Constraint(_))
        ),
        "{CASE}: an amend on a box_id that names no box is a Constraint"
    );
    assert!(
        matches!(
            store
                .retire_memory_entry(entry.id, 1, ids::USER, Some(BoxId::new()))
                .await,
            Err(StoreError::Constraint(_))
        ),
        "{CASE}: a retire on a box_id that names no box is a Constraint"
    );

    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![entry.clone()],
        "{CASE}: no refusal wrote a row or moved one"
    );
    assert_eq!(
        memory_history(CASE, store, entry.id).await.len(),
        1,
        "{CASE}: no refusal wrote a revision"
    );
}
