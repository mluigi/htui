//! MOD-26 M1 and M2 personas, and MOD-72 T1 tool-call counts.

use super::*;

// ------------------------------------------------------------------------------------------------
// MOD-26 milestone 1: the persona registry and the phase binding (plan D3-D5)
// ------------------------------------------------------------------------------------------------

/// A persona request with a fresh id, an empty description and the narrowing-free blobs.
pub(super) fn new_persona(name: &str, body: &str) -> NewPersona {
    NewPersona {
        id: PersonaId::new(),
        name: name.to_owned(),
        description: String::new(),
        body: body.to_owned(),
        tools: PersonaTools::default(),
        permission: PersonaPermission::default(),
    }
}

/// The registry's names, in the order the store answers them.
pub(super) async fn persona_names<S: WriteStore>(case: &str, store: &S) -> Vec<String> {
    store
        .personas()
        .await
        .expect(case)
        .into_iter()
        .map(|row| row.name)
        .collect()
}

/// The registry row named `name`, or a panic naming the case.
pub(super) async fn persona_named<S: WriteStore>(case: &str, store: &S, name: &str) -> Persona {
    store
        .personas()
        .await
        .expect(case)
        .into_iter()
        .find(|row| row.name == name)
        .unwrap_or_else(|| panic!("{case}: the registry holds `{name}`"))
}

/// The sentence of a `Constraint` refusal, or a panic naming the case and what was tried: a
/// backend's own wording for a clash, which another write is then held to.
pub(super) fn clash_sentence<T: core::fmt::Debug>(
    case: &str,
    outcome: Result<T, StoreError>,
    what: &str,
) -> String {
    match outcome {
        Err(StoreError::Constraint(message)) => message,
        other => panic!("{case}: {what} is Constraint, got {other:?}"),
    }
}

/// A `Constraint` carrying exactly `sentence`, or a panic naming the case and what was tried.
pub(super) fn constraint_exactly<T: core::fmt::Debug>(
    case: &str,
    outcome: Result<T, StoreError>,
    sentence: &str,
    what: &str,
) {
    match outcome {
        Err(StoreError::Constraint(message)) => assert_eq!(
            message, sentence,
            "{case}: {what}: the refusal is worded once for both stores"
        ),
        other => panic!("{case}: {what} is Constraint({sentence:?}), got {other:?}"),
    }
}

/// MOD-26 plan D4: the registry is listed in name byte order; a create returns its input with
/// both stamps equal; a taken id, then a taken name, is refused and writes nothing.
pub(super) async fn personas_are_listed_by_name_and_created_once<S: WriteStore>(store: &S) {
    const CASE: &str = "personas_are_listed_by_name_and_created_once";
    assert_eq!(
        persona_names(CASE, store).await,
        ["architect", "reviewer"],
        "{CASE}: the demo registry is the two seeds, in name byte order"
    );

    let mut scout = new_persona("scout", "You scout.");
    scout.tools.deny_kinds = vec!["execute".to_owned()];
    let created = store.create_persona(scout.clone()).await.expect(CASE);
    assert_eq!(
        (
            created.id,
            created.name.as_str(),
            created.description.as_str(),
            created.body.as_str(),
            &created.tools,
            &created.permission,
        ),
        (
            scout.id,
            scout.name.as_str(),
            scout.description.as_str(),
            scout.body.as_str(),
            &scout.tools,
            &scout.permission,
        ),
        "{CASE}: the row is the request"
    );
    assert_eq!(
        created.created_at, created.updated_at,
        "{CASE}: a new row has not been edited"
    );
    assert_eq!(
        persona_names(CASE, store).await,
        ["architect", "reviewer", "scout"],
        "{CASE}: the new row is listed in name order"
    );
    assert_eq!(
        persona_named(CASE, store, "scout").await,
        created,
        "{CASE}: the row reads back as the create answered it"
    );

    let mut twin = new_persona("scout-twin", "You scout twice.");
    twin.id = scout.id;
    constraint_exactly(
        CASE,
        store.create_persona(twin).await,
        &already_exists("persona", scout.id),
        "a taken id",
    );
    constraint_exactly(
        CASE,
        store
            .create_persona(new_persona("scout", "You scout again."))
            .await,
        &already_exists("persona", "scout"),
        "a taken name",
    );
    assert_eq!(
        persona_names(CASE, store).await,
        ["architect", "reviewer", "scout"],
        "{CASE}: the refusals wrote nothing"
    );
}

/// MOD-26 plan D4: an edit is a compare-and-set on `persona.updated_at`, in `update_skill`'s
/// order: `NotFound`, then `Stale` (even for a patch that would be refused), then `Constraint`.
/// An all-`None` patch still moves the token.
pub(super) async fn update_persona_is_a_compare_and_set<S: WriteStore>(store: &S) {
    const CASE: &str = "update_persona_is_a_compare_and_set";
    let row = persona_named(CASE, store, "architect").await;
    let body = |text: &str| PersonaPatch {
        body: Some(text.to_owned()),
        ..PersonaPatch::default()
    };

    not_found_on(
        CASE,
        store
            .update_persona(PersonaId::new(), row.updated_at, body("x"))
            .await,
        "persona",
        "an unknown id",
    );
    let current = stale(
        CASE,
        store
            .update_persona(
                row.id,
                row.updated_at - TimeDelta::seconds(1),
                PersonaPatch {
                    name: Some("Bad".to_owned()),
                    ..PersonaPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        current, row,
        "{CASE}: a spent token is Stale before the patch is judged, carrying the row"
    );

    let edited = applied(
        CASE,
        store
            .update_persona(row.id, row.updated_at, body("Design it first.\n"))
            .await
            .expect(CASE),
    );
    assert_eq!(
        edited.body, "Design it first.\n",
        "{CASE}: the body changed"
    );
    assert!(
        edited.updated_at > row.updated_at,
        "{CASE}: the edit moved the token"
    );
    assert_eq!(
        Persona {
            body: row.body.clone(),
            updated_at: row.updated_at,
            ..edited.clone()
        },
        row,
        "{CASE}: every `None` field is kept"
    );

    let now = stale(
        CASE,
        store
            .update_persona(row.id, row.updated_at, body("Again.\n"))
            .await
            .expect(CASE),
    );
    assert_eq!(now, edited, "{CASE}: the old token finds the edited row");

    constraint_exactly(
        CASE,
        store
            .update_persona(
                row.id,
                edited.updated_at,
                PersonaPatch {
                    name: Some("reviewer".to_owned()),
                    ..PersonaPatch::default()
                },
            )
            .await,
        &already_exists("persona", "reviewer"),
        "a rename into a taken name",
    );

    let touched = applied(
        CASE,
        store
            .update_persona(row.id, edited.updated_at, PersonaPatch::default())
            .await
            .expect(CASE),
    );
    assert!(
        touched.updated_at > edited.updated_at,
        "{CASE}: an all-`None` patch still stamps updated_at"
    );
    assert_eq!(
        Persona {
            updated_at: edited.updated_at,
            ..touched
        },
        edited,
        "{CASE}: an all-`None` patch changes nothing else"
    );
}

/// MOD-26 plan D3 (I-1, I-2): every widening shape the persona rules know, the list the
/// `model::persona` unit test walks, is refused with its exact sentence by `create_persona` and,
/// as a patch, by `update_persona`. Nothing is written.
pub(super) async fn persona_writers_refuse_every_widening_shape<S: WriteStore>(store: &S) {
    const CASE: &str = "persona_writers_refuse_every_widening_shape";
    let before = store.personas().await.expect(CASE);
    let reviewer = persona_named(CASE, store, "reviewer").await;

    let rule = |matcher: PersonaMatch| PersonaRule {
        matcher,
        answer: PersonaAnswer::RejectOnce,
        reason: String::new(),
    };
    let tools = |edit: &dyn Fn(&mut PersonaTools)| {
        let mut tools = PersonaTools::default();
        edit(&mut tools);
        tools
    };
    let rules = |rules: Vec<PersonaRule>| PersonaPermission {
        default: None,
        rules,
    };

    let mut shapes: Vec<(NewPersona, PersonaPatch, String)> = Vec::new();
    let mut push = |edit: &dyn Fn(&mut NewPersona), patch: PersonaPatch, sentence: String| {
        let mut new = new_persona("scout", "You scout.");
        edit(&mut new);
        shapes.push((new, patch, sentence));
    };
    push(
        &|new| new.name = "Bad Name".to_owned(),
        PersonaPatch {
            name: Some("Bad Name".to_owned()),
            ..PersonaPatch::default()
        },
        invalid_persona_name("Bad Name"),
    );
    push(
        &|new| new.description = "a\0b".to_owned(),
        PersonaPatch {
            description: Some("a\0b".to_owned()),
            ..PersonaPatch::default()
        },
        has_nul("persona.description"),
    );
    for (body, sentence) in [
        (" \n\t\n", BLANK_PERSONA_BODY.to_owned()),
        ("You\0 review", has_nul("persona.body")),
    ] {
        push(
            &|new| new.body = body.to_owned(),
            PersonaPatch {
                body: Some(body.to_owned()),
                ..PersonaPatch::default()
            },
            sentence,
        );
    }
    let mut narrowings: Vec<(PersonaTools, String)> = ["", "Read Grep", "Read,Grep", "Re\0ad"]
        .into_iter()
        .map(|bad| {
            (
                tools(&|tools| tools.allow.push(bad.to_owned())),
                not_a_tool_name("allow", bad),
            )
        })
        .collect();
    narrowings.push((
        tools(&|tools| tools.allow.push("mcp__x__y".to_owned())),
        allow_names_an_mcp_tool("mcp__x__y"),
    ));
    narrowings.push((
        tools(&|tools| tools.deny.push("Bash Output".to_owned())),
        not_a_tool_name("deny", "Bash Output"),
    ));
    for kind in ["think", "switch_mode", "other", "Edit"] {
        narrowings.push((
            tools(&|tools| tools.deny_kinds.push(kind.to_owned())),
            kind_not_narrowable(kind),
        ));
    }
    for (narrowing, sentence) in narrowings {
        push(
            &|new| new.tools = narrowing.clone(),
            PersonaPatch {
                tools: Some(narrowing.clone()),
                ..PersonaPatch::default()
            },
            sentence,
        );
    }
    let permissions = [
        (
            rules(vec![rule(PersonaMatch::default())]),
            RULE_MATCHES_EVERYTHING.to_owned(),
        ),
        (
            rules(vec![rule(PersonaMatch {
                path_prefix: Some("/e\0tc".to_owned()),
                ..PersonaMatch::default()
            })]),
            has_nul("persona.permission.rules"),
        ),
        (
            rules(vec![PersonaRule {
                reason: "no\0".to_owned(),
                ..rule(PersonaMatch {
                    tool_kind: Some("execute".to_owned()),
                    ..PersonaMatch::default()
                })
            }]),
            has_nul("persona.permission.rules"),
        ),
    ];
    for (permission, sentence) in permissions {
        push(
            &|new| new.permission = permission.clone(),
            PersonaPatch {
                permission: Some(permission.clone()),
                ..PersonaPatch::default()
            },
            sentence,
        );
    }
    push(
        &|new| {
            new.permission = rules(vec![rule(PersonaMatch {
                tool_kind: Some("exec".into()),
                ..PersonaMatch::default()
            })]);
        },
        PersonaPatch {
            permission: Some(rules(vec![rule(PersonaMatch {
                tool_kind: Some("exec".into()),
                ..PersonaMatch::default()
            })])),
            ..PersonaPatch::default()
        },
        rule_kind_unknown("exec"),
    );
    assert_eq!(
        shapes.len(),
        18,
        "{CASE}: every shape of the D3 list and milestone 2's misspelt rule kind (D18)"
    );

    for (new, patch, sentence) in shapes {
        let what = format!("{new:?}");
        constraint_exactly(
            CASE,
            store.create_persona(new).await,
            &sentence,
            &format!("create {what}"),
        );
        constraint_exactly(
            CASE,
            store
                .update_persona(reviewer.id, reviewer.updated_at, patch.clone())
                .await,
            &sentence,
            &format!("patch {patch:?}"),
        );
    }
    assert_eq!(
        store.personas().await.expect(CASE),
        before,
        "{CASE}: no refusal wrote anything"
    );
}

/// MOD-26 plan D5: a phase that names no persona row is refused with `references_no_row`'s
/// sentence by both phase writers, after the position and name clashes: a write that both clashes
/// and names no persona is refused with the clash's own sentence, the one the same write naming
/// no persona at all gets (MOD-26 review L3); nothing is written. MOD-137 blueprint §T2.2 steps
/// 5-6: a divide node's four references are refused in the same words, each alone, and a row
/// with two bad references names the personas before the agents in both stores.
pub(super) async fn a_phase_naming_no_persona_is_refused<S: WriteStore>(store: &S) {
    const CASE: &str = "a_phase_naming_no_persona_is_refused";
    let unknown = PersonaId::new();
    let sentence = references_no_row("step_graph_phase.persona_id", unknown, "persona");
    let before = store.phases(ids::GRAPH_HTUI_FEAT).await.expect(CASE);

    constraint_exactly(
        CASE,
        store
            .create_phase(&StepGraphPhase {
                persona_id: Some(unknown),
                ..new_phase(ids::GRAPH_HTUI_FEAT, 9, "cut")
            })
            .await,
        &sentence,
        "a create naming no persona",
    );
    for (position, name, what) in [(0, "cut", "a taken position"), (9, "prd", "a taken name")] {
        let clash = clash_sentence(
            CASE,
            store
                .create_phase(&new_phase(ids::GRAPH_HTUI_FEAT, position, name))
                .await,
            what,
        );
        assert_ne!(clash, sentence, "{CASE}: {what} is not the persona refusal");
        constraint_exactly(
            CASE,
            store
                .create_phase(&StepGraphPhase {
                    persona_id: Some(unknown),
                    ..new_phase(ids::GRAPH_HTUI_FEAT, position, name)
                })
                .await,
            &clash,
            &format!("a create with {what} naming no persona (D5: the clash first)"),
        );
    }

    // MOD-137 §T2.2 steps 5-6: Postgres's FK triggers fire in constraint order (planner_agent
    // before integrate_persona), so the two-references rows pin that the writer decides first.
    let divide = || StepGraphPhase {
        split: Split::Divide,
        ..new_phase(ids::GRAPH_HTUI_FEAT, 9, "cut")
    };
    let (persona, agent) = (PersonaId::new(), AgentId::new());
    let persona_sentence =
        |column: &str| references_no_row(&format!("step_graph_phase.{column}"), persona, "persona");
    let agent_sentence =
        |column: &str| references_no_row(&format!("step_graph_phase.{column}"), agent, "agent");
    for (phase, sentence, what) in [
        (
            StepGraphPhase {
                planner_persona_id: Some(persona),
                ..divide()
            },
            persona_sentence("planner_persona_id"),
            "a divide node naming no planner persona",
        ),
        (
            StepGraphPhase {
                planner_agent_id: Some(agent),
                ..divide()
            },
            agent_sentence("planner_agent_id"),
            "a divide node naming no planner agent",
        ),
        (
            StepGraphPhase {
                integrate_persona_id: Some(persona),
                ..divide()
            },
            persona_sentence("integrate_persona_id"),
            "a divide node naming no integrate persona",
        ),
        (
            StepGraphPhase {
                integrate_agent_id: Some(agent),
                ..divide()
            },
            agent_sentence("integrate_agent_id"),
            "a divide node naming no integrate agent",
        ),
        (
            StepGraphPhase {
                planner_agent_id: Some(agent),
                integrate_persona_id: Some(persona),
                ..divide()
            },
            persona_sentence("integrate_persona_id"),
            "a divide node naming no planner agent and no integrate persona (personas first)",
        ),
        (
            StepGraphPhase {
                planner_agent_id: Some(agent),
                integrate_agent_id: Some(agent),
                planner_persona_id: Some(persona),
                ..divide()
            },
            persona_sentence("planner_persona_id"),
            "a divide node naming no planner persona and no agents (personas first)",
        ),
    ] {
        constraint_exactly(CASE, store.create_phase(&phase).await, &sentence, what);
    }

    let phase = before
        .iter()
        .find(|row| row.name == "plan")
        .expect("the FEAT graph has a plan phase");
    constraint_exactly(
        CASE,
        store
            .update_phase(
                phase.id,
                phase.updated_at,
                PhasePatch {
                    persona: Some(Some(unknown)),
                    ..PhasePatch::default()
                },
            )
            .await,
        &sentence,
        "an update naming no persona",
    );
    for (patch, what) in [
        (
            PhasePatch {
                position: Some(0),
                ..PhasePatch::default()
            },
            "a taken position",
        ),
        (
            PhasePatch {
                name: Some("prd".to_owned()),
                ..PhasePatch::default()
            },
            "a taken name",
        ),
    ] {
        let clash = clash_sentence(
            CASE,
            store
                .update_phase(phase.id, phase.updated_at, patch.clone())
                .await,
            what,
        );
        assert_ne!(clash, sentence, "{CASE}: {what} is not the persona refusal");
        constraint_exactly(
            CASE,
            store
                .update_phase(
                    phase.id,
                    phase.updated_at,
                    PhasePatch {
                        persona: Some(Some(unknown)),
                        ..patch
                    },
                )
                .await,
            &clash,
            &format!("an update to {what} naming no persona (D5: the clash first)"),
        );
    }
    assert_eq!(
        store.phases(ids::GRAPH_HTUI_FEAT).await.expect(CASE),
        before,
        "{CASE}: the refusals wrote nothing"
    );
}

/// MOD-26 plan D5: `PhasePatch.persona` is a three-way edit: `Some(Some(id))` binds, `None`
/// leaves the binding alone, `Some(None)` clears it. `phases()` reads each state back.
pub(super) async fn a_phase_persona_binding_sets_keeps_and_clears<S: WriteStore>(store: &S) {
    const CASE: &str = "a_phase_persona_binding_sets_keeps_and_clears";
    let reviewer = persona_named(CASE, store, "reviewer").await.id;
    let phase = store
        .phases(ids::GRAPH_HTUI_FEAT)
        .await
        .expect(CASE)
        .into_iter()
        .find(|row| row.name == "plan")
        .expect("the FEAT graph has a plan phase");
    assert_eq!(phase.persona_id, None, "{CASE}: no fixture phase is bound");
    let read_back = |id: PhaseId| async move {
        store
            .phases(ids::GRAPH_HTUI_FEAT)
            .await
            .expect(CASE)
            .into_iter()
            .find(|row| row.id == id)
            .expect("the phase is still there")
    };

    let bound = applied(
        CASE,
        store
            .update_phase(
                phase.id,
                phase.updated_at,
                PhasePatch {
                    persona: Some(Some(reviewer)),
                    ..PhasePatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(bound.persona_id, Some(reviewer), "{CASE}: the binding set");
    assert_eq!(read_back(phase.id).await, bound, "{CASE}: read back bound");

    let renamed = applied(
        CASE,
        store
            .update_phase(
                phase.id,
                bound.updated_at,
                PhasePatch {
                    name: Some("design".to_owned()),
                    ..PhasePatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (renamed.name.as_str(), renamed.persona_id),
        ("design", Some(reviewer)),
        "{CASE}: a patch without `persona` keeps the binding"
    );
    assert_eq!(read_back(phase.id).await, renamed, "{CASE}: read back kept");

    let cleared = applied(
        CASE,
        store
            .update_phase(
                phase.id,
                renamed.updated_at,
                PhasePatch {
                    persona: Some(None),
                    ..PhasePatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(cleared.persona_id, None, "{CASE}: `Some(None)` clears it");
    assert_eq!(cleared.name, "design", "{CASE}: and keeps the rest");
    assert_eq!(
        read_back(phase.id).await,
        cleared,
        "{CASE}: read back cleared"
    );
}

// ------------------------------------------------------------------------------------------
// MOD-72 T1 (plan D1-D3; blueprint B-2, B-4, E3, E7): per-step tool-call counts. The fixture's
// read side is `tool_call_counts_read_back` above; this case writes the shapes the fixture lacks.
// ------------------------------------------------------------------------------------------

/// One `session_event` row of `kind` for `step` at `seq`, with `payload`; a tool row carries a
/// `tool_call_id` (§4.3).
pub(super) fn tool_event(step: StepId, seq: i32, kind: EventKind, payload: Value) -> SessionEvent {
    SessionEvent {
        run_step_id: step,
        seq,
        turn: 0,
        kind,
        role: EventRole::Agent,
        tool_call_id: Some(format!("call-{seq}")),
        payload,
        raw: None,
        at: Utc::now(),
    }
}

/// `calls` `tool_kind` calls of `step`, as `tool_call_counts` answers it.
pub(super) fn tool_calls_of(step: StepId, tool_kind: &str, calls: u32) -> ToolCallCount {
    ToolCallCount {
        step,
        tool_kind: tool_kind.to_owned(),
        calls,
    }
}

/// MOD-72 plan D1-D3: counts per step and kind across two steps of one run; a `tool_result` and
/// a chat row are not calls; a missing, `null` or non-string `tool_kind` is `other` on every
/// backend (blueprint B-2); another item's run stays its own.
pub(super) async fn tool_call_counts_group_by_step_and_kind<S: WriteStore>(store: &S) {
    const CASE: &str = "tool_call_counts_group_by_step_and_kind";
    // Blueprint B-4: `ANA-2` (open) and `CLEAN-1` (failed) may queue a run; `FEAT-1` may not.
    let run = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new()))
        .await
        .expect(CASE)
        .id;
    let first = store
        .create_step(new_run_step(run, 0, 1, 0))
        .await
        .expect(CASE)
        .id;
    let second = store
        .create_step(new_run_step(run, 1, 1, 0))
        .await
        .expect(CASE)
        .id;
    let other_run = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_CLEAN_1, Vec::new()))
        .await
        .expect(CASE)
        .id;
    let elsewhere = store
        .create_step(new_run_step(other_run, 0, 1, 0))
        .await
        .expect(CASE)
        .id;

    let call = EventKind::ToolCall;
    let batches = [
        vec![
            tool_event(
                first,
                0,
                call,
                json!({ "title": "cargo test", "tool_kind": "execute" }),
            ),
            // A result names its call's kind too, so a kind-blind count would say 3.
            tool_event(
                first,
                1,
                EventKind::ToolResult,
                json!({ "status": "completed", "tool_kind": "execute" }),
            ),
            tool_event(
                first,
                2,
                call,
                json!({ "title": "cargo fmt", "tool_kind": "execute" }),
            ),
            tool_event(
                first,
                3,
                call,
                json!({ "title": "Read src/main.rs", "tool_kind": "read" }),
            ),
            tool_event(first, 4, call, json!({ "title": "no kind at all" })),
            chat_event(first, 5),
        ],
        vec![
            tool_event(
                second,
                0,
                call,
                json!({ "title": "Edit", "tool_kind": "edit" }),
            ),
            tool_event(
                second,
                1,
                call,
                json!({ "title": "null kind", "tool_kind": null }),
            ),
            tool_event(
                second,
                2,
                call,
                json!({ "title": "number kind", "tool_kind": 7 }),
            ),
        ],
        vec![tool_event(
            elsewhere,
            0,
            call,
            json!({ "title": "Read", "tool_kind": "read" }),
        )],
    ];
    for rows in &batches {
        assert_eq!(
            store
                .append_events(StepFence::Unleased, rows)
                .await
                .expect(CASE),
            rows.len(),
            "{CASE}: an unclaimed run's rows land unleased"
        );
    }

    let mut expected = vec![
        tool_calls_of(first, "execute", 2),
        tool_calls_of(first, "other", 1),
        tool_calls_of(first, "read", 1),
        tool_calls_of(second, "edit", 1),
        tool_calls_of(second, "other", 2),
    ];
    ToolCallCount::sort_canonical(&mut expected);
    assert_eq!(
        store.tool_call_counts(ids::HTUI_ANA_2).await.expect(CASE),
        expected,
        "{CASE}: per step and kind; the result and the chat row are not calls; a missing, null \
         or numeric kind is `other`"
    );
    assert_eq!(
        store.tool_call_counts(ids::HTUI_CLEAN_1).await.expect(CASE),
        vec![tool_calls_of(elsewhere, "read", 1)],
        "{CASE}: the other item's run is its own"
    );
}

// ------------------------------------------------------------------------------------------------
// MOD-26 milestone 2: deleting a persona (plan D14, I-9)
// ------------------------------------------------------------------------------------------------

/// The fixture phase `name` of `graph`, or a panic naming the case.
pub(super) async fn phase_named<S: WriteStore>(
    case: &str,
    store: &S,
    graph: StepGraphId,
    name: &str,
) -> StepGraphPhase {
    store
        .phases(graph)
        .await
        .expect(case)
        .into_iter()
        .find(|row| row.name == name)
        .unwrap_or_else(|| panic!("{case}: graph {graph} has a `{name}` phase"))
}

/// Sets `phase`'s binding (`Some(id)`) or clears it (`None`) under its current token.
pub(super) async fn bind_phase<S: WriteStore>(
    case: &str,
    store: &S,
    phase: &StepGraphPhase,
    persona: Option<PersonaId>,
) -> StepGraphPhase {
    applied(
        case,
        store
            .update_phase(
                phase.id,
                phase.updated_at,
                PhasePatch {
                    persona: Some(persona),
                    ..PhasePatch::default()
                },
            )
            .await
            .expect(case),
    )
}

/// MOD-26 milestone 2 D14: an unbound persona is deleted once; the second delete, and a delete of
/// an id that never existed, is `NotFound { entity: "persona" }`. The fixture's `architect` binds
/// no phase, so it goes too.
pub(super) async fn delete_persona_removes_an_unbound_row_once<S: WriteStore>(store: &S) {
    const CASE: &str = "delete_persona_removes_an_unbound_row_once";
    let scout = store
        .create_persona(new_persona("scout", "You scout."))
        .await
        .expect(CASE);
    store.delete_persona(scout.id).await.expect(CASE);
    assert_eq!(
        persona_names(CASE, store).await,
        ["architect", "reviewer"],
        "{CASE}: the deleted row is gone from the registry"
    );
    for (id, what) in [
        (scout.id, "a deleted id"),
        (PersonaId::new(), "an unknown id"),
    ] {
        match store.delete_persona(id).await {
            Err(StoreError::NotFound {
                entity: "persona", ..
            }) => {}
            other => panic!("{CASE}: deleting {what} is NotFound(persona), got {other:?}"),
        }
    }
    store
        .delete_persona(ids::PERSONA_ARCHITECT)
        .await
        .expect("the fixture binds `architect` to no phase");
    assert_eq!(
        persona_names(CASE, store).await,
        ["reviewer"],
        "{CASE}: a seeded unbound persona is deleted too"
    );
}

/// MOD-26 milestone 2 D14 (I-9): a persona bound to phases is refused with
/// [`persona_is_bound`](crate::store::persona_is_bound)'s sentence, which names each phase as
/// `<slug>/<graph>/<phase>` sorted by that triple, an override graph's copy included; the row
/// survives. Once every phase is cleared (`Some(None)`) the delete goes through and the phases
/// stay, unbound. Postgres's race with a concurrent bind is
/// `pg_criteria.rs::a_bind_racing_a_persona_delete_still_names_the_phase`.
pub(super) async fn a_bound_persona_is_not_deleted_and_names_its_phases<S: WriteStore>(store: &S) {
    const CASE: &str = "a_bound_persona_is_not_deleted_and_names_its_phases";
    let reviewer = ids::PERSONA_REVIEWER;
    let htui = phase_named(CASE, store, ids::GRAPH_HTUI_FEAT, "review").await;
    let agy = phase_named(CASE, store, ids::GRAPH_AGY_FEAT, "review").await;
    let htui = bind_phase(CASE, store, &htui, Some(reviewer)).await;
    let agy = bind_phase(CASE, store, &agy, Some(reviewer)).await;
    let graph = store
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Project(ids::PROJECT_HTUI),
            name: "HTUI-3-override".to_owned(),
            description: String::new(),
            is_override: true,
        })
        .await
        .expect(CASE);
    let copy = store
        .create_phase(&StepGraphPhase {
            persona_id: Some(reviewer),
            ..new_phase(graph.id, 0, "review")
        })
        .await
        .expect(CASE);

    constraint_exactly(
        CASE,
        store.delete_persona(reviewer).await,
        "persona `reviewer` is bound to 3 phases (`agy/feature/review`, \
         `htui/HTUI-3-override/review`, `htui/feature/review`); clear them in Settings \u{203a} \
         Kinds first",
        "delete a persona three phases bind",
    );
    assert_eq!(
        persona_names(CASE, store).await,
        ["architect", "reviewer"],
        "{CASE}: the refusal deleted nothing"
    );

    let mut cleared = Vec::new();
    for phase in [&htui, &agy, &copy] {
        cleared.push(bind_phase(CASE, store, phase, None).await);
    }
    store
        .delete_persona(reviewer)
        .await
        .expect("no phase binds `reviewer` any more");
    assert_eq!(
        persona_names(CASE, store).await,
        ["architect"],
        "{CASE}: the unbound persona is deleted"
    );
    for (row, graph_id) in cleared
        .iter()
        .zip([ids::GRAPH_HTUI_FEAT, ids::GRAPH_AGY_FEAT, graph.id])
    {
        let after = store
            .phases(graph_id)
            .await
            .expect(CASE)
            .into_iter()
            .find(|phase| phase.id == row.id)
            .unwrap_or_else(|| panic!("{CASE}: phase {} survives the delete", row.id));
        assert_eq!(after.persona_id, None, "{CASE}: {} stays unbound", row.name);
    }
}

/// MOD-26 milestone 2 D14: a persona bound to seven phases names the first five in triple order
/// and counts the other two.
pub(super) async fn a_persona_bound_to_many_phases_names_five_and_counts_the_rest<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "a_persona_bound_to_many_phases_names_five_and_counts_the_rest";
    let architect = ids::PERSONA_ARCHITECT;
    for (graph, name) in [
        (ids::GRAPH_HTUI_FEAT, "prd"),
        (ids::GRAPH_HTUI_FEAT, "plan"),
        (ids::GRAPH_HTUI_FEAT, "implement"),
        (ids::GRAPH_HTUI_FEAT, "review"),
        (ids::GRAPH_HTUI_ANA, "research"),
        (ids::GRAPH_HTUI_ANA, "verdict"),
        (ids::GRAPH_HTUI_FIX, "reproduce"),
    ] {
        let phase = phase_named(CASE, store, graph, name).await;
        bind_phase(CASE, store, &phase, Some(architect)).await;
    }
    constraint_exactly(
        CASE,
        store.delete_persona(architect).await,
        "persona `architect` is bound to 7 phases (`htui/analysis/research`, \
         `htui/analysis/verdict`, `htui/bug/reproduce`, `htui/feature/implement`, \
         `htui/feature/plan` and 2 more); clear them in Settings \u{203a} Kinds first",
        "delete a persona seven phases bind",
    );
    assert_eq!(
        persona_names(CASE, store).await,
        ["architect", "reviewer"],
        "{CASE}: the refusal deleted nothing"
    );
}

/// MOD-13 milestone 5 D12: a hand-written note (`via_step_id: None`, on the fixture box) and a
/// hand-written document (`produced_by_step_id: None`) read back field-equal through `notes`,
/// `documents` and `document`. The fixture's `plan` v2 is step-produced, so the hand-written
/// version follows a step's. `gate_answers_write_their_outcome`'s note carries a step, and
/// `write_document_allocates_its_version` asserts versions and ranking only.
pub(super) async fn hand_written_rows_round_trip<S: WriteStore>(store: &S) {
    const CASE: &str = "hand_written_rows_round_trip";

    let new_note = NewNote {
        id: NoteId::new(),
        item_id: ids::HTUI_FEAT_1,
        body: "  - by hand\nsecond line".to_owned(),
        created_by: ids::USER,
        box_id: Some(ids::BOX),
        via_step_id: None,
        created_at: seam_clock(),
    };
    let expected = Note {
        id: new_note.id,
        item_id: new_note.item_id,
        body: new_note.body.clone(),
        created_by: new_note.created_by,
        box_id: new_note.box_id,
        via_step_id: new_note.via_step_id,
        created_at: new_note.created_at,
    };
    let note = store.add_note(new_note).await.expect(CASE);
    assert_eq!(
        note, expected,
        "{CASE}: `add_note` answers the note it was given"
    );
    // Found by id: the fixture's notes are not pinned to now, so no order is asserted.
    let notes = store.notes(ids::HTUI_FEAT_1).await.expect(CASE);
    assert_eq!(
        notes.iter().find(|row| row.id == expected.id),
        Some(&expected),
        "{CASE}: `notes` reads the hand-written note back field-equal"
    );

    let new_document = NewDocument {
        id: DocumentId::new(),
        item_id: ids::HTUI_FEAT_1,
        kind: "plan".to_owned(),
        title: "Plan: by hand".to_owned(),
        body: "# Plan\n\nWritten by hand.".to_owned(),
        produced_by_step_id: None,
        created_by: ids::USER,
        created_at: seam_clock(),
    };
    let expected = Document {
        id: new_document.id,
        item_id: new_document.item_id,
        kind: new_document.kind.clone(),
        version: 3,
        title: new_document.title.clone(),
        body: new_document.body.clone(),
        produced_by_step_id: new_document.produced_by_step_id,
        created_by: new_document.created_by,
        created_at: new_document.created_at,
    };
    let document = store.write_document(new_document).await.expect(CASE);
    assert_eq!(
        document, expected,
        "{CASE}: `write_document` answers version 3 (the fixture holds step-produced plan v1 and \
         v2)"
    );
    assert_eq!(
        store.document(expected.id).await.expect(CASE),
        Some(expected.clone()),
        "{CASE}: `document` reads the hand-written document back field-equal"
    );
    let heads = store.documents(ids::HTUI_FEAT_1).await.expect(CASE);
    assert!(
        heads.contains(&expected.head()),
        "{CASE}: `documents` lists the hand-written head, got {heads:?}"
    );
}

/// MOD-37 milestone 5 (R-48): `record_opening` writes `run_step.opening`, which only the run
/// summary carries (it is not a [`RunStep`] field). A fresh step reads `None`; the write lands,
/// moves the step's `updated_at` (so the mirror picks it up), and a second write replaces the
/// first. A sibling step keeps `None`, and an unknown step is `NotFound`.
pub(super) async fn record_opening_lands_on_the_run_summary_and_bumps_updated_at<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "record_opening_lands_on_the_run_summary_and_bumps_updated_at";
    async fn opening<S: ReadStore>(store: &S, run: RunId, step: StepId) -> Option<StepOpening> {
        store
            .runs(ids::HTUI_ANA_2)
            .await
            .expect(CASE)
            .into_iter()
            .find(|row| row.id == run)
            .unwrap_or_else(|| panic!("{CASE}: ANA-2 lists run {run}"))
            .steps
            .into_iter()
            .find(|row| row.id == step)
            .unwrap_or_else(|| panic!("{CASE}: run {run} lists step {step}"))
            .opening
    }

    let run = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new()))
        .await
        .expect(CASE)
        .id;
    let spec = new_run_step(run, 0, 1, 0);
    let step = spec.id;
    store.create_step(spec).await.expect(CASE);
    let sibling_spec = new_run_step(run, 1, 1, 0);
    let sibling = sibling_spec.id;
    store.create_step(sibling_spec).await.expect(CASE);
    assert_eq!(
        opening(store, run, step).await,
        None,
        "{CASE}: a step never bound to a promoted chat has no opening"
    );

    let before = step_row(CASE, store, run, step).await.updated_at;
    store
        .record_opening(step, StepOpening::ResumeFailed)
        .await
        .expect(CASE);
    assert_eq!(
        opening(store, run, step).await,
        Some(StepOpening::ResumeFailed),
        "{CASE}: the summary carries the opening just written"
    );
    assert!(
        step_row(CASE, store, run, step).await.updated_at > before,
        "{CASE}: the write moves the step's `updated_at`, so the mirror picks the column up"
    );

    store
        .record_opening(step, StepOpening::Handoff)
        .await
        .expect(CASE);
    assert_eq!(
        opening(store, run, step).await,
        Some(StepOpening::Handoff),
        "{CASE}: a second write replaces the first"
    );
    assert_eq!(
        opening(store, run, sibling).await,
        None,
        "{CASE}: the sibling step keeps no opening"
    );

    let missing = store
        .record_opening(StepId::new(), StepOpening::Resumed)
        .await;
    assert!(
        matches!(
            missing,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an unknown step is `NotFound`, got {missing:?}"
    );
}
