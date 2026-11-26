//! The inherent reads, ready items, skills, personas and graph resolution.

use super::*;

/// The eleven inherent reads of ANA-2 §8 that `Backend`'s `match self` will dispatch (plan
/// D1, blueprint F-N): each answers from the fixture, and the two that take an id refuse an
/// unknown one.
#[tokio::test]
async fn the_eleven_inherent_reads_answer_from_the_fixture() {
    let store = MemStore::demo();
    assert_eq!(
        store
            .step_graph(ids::GRAPH_HTUI_FEAT)
            .await
            .expect("the graph reads back")
            .map(|row| row.id),
        Some(ids::GRAPH_HTUI_FEAT)
    );
    assert!(
        store
            .phase_agents(ids::PHASE_HTUI_IMPLEMENT)
            .await
            .expect("the read is total")
            .is_empty(),
        "the fixture seeds no phase_agent row"
    );
    assert!(
        store
            .prompt_template(ids::PROJECT_HTUI, "implement", None)
            .await
            .expect("the template reads back")
            .is_some(),
        "no version pin means the latest"
    );
    assert!(
        store
            .prompt_template(ids::PROJECT_HTUI, "implement", Some(99))
            .await
            .expect("the template reads back")
            .is_none(),
        "a pin that cannot be honoured resolves to nothing"
    );
    let resolved = store
        .resolve_graph(ids::HTUI_FEAT_1)
        .await
        .expect("the graph resolves")
        .expect("FEAT items have a default graph");
    assert_eq!(resolved.graph.id, ids::GRAPH_HTUI_FEAT);
    assert_eq!(
        resolved
            .phases
            .iter()
            .map(|row| row.phase.position)
            .collect::<Vec<_>>(),
        vec![0, 1, 2, 3],
        "phases in position order"
    );
    assert!(
        resolved.phases.iter().all(|row| row.agents.is_empty()),
        "the fixture seeds no phase_agent row"
    );
    assert!(
        store
            .agent_boxes(ids::BOX)
            .await
            .expect("the read is total")
            .is_empty(),
        "no fixture probes a box"
    );
    assert_eq!(
        store
            .box_row(ids::BOX)
            .await
            .expect("the box reads back")
            .map(|row| row.hostname),
        Some("DESKTOP-HTUI".to_owned())
    );
    assert!(
        store
            .repo_paths(ids::BOX)
            .await
            .expect("the read is total")
            .is_empty()
    );

    let needs_cuda = store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: "needs a GPU toolchain".to_owned(),
            body: String::new(),
            required_tags: vec!["cuda".to_owned()],
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("the mint lands")
        .id;
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI],
    };
    let ready: Vec<ItemId> = store
        .ready_items(&scope, ids::BOX)
        .await
        .expect("the read is total")
        .into_iter()
        .map(|row| row.id)
        .collect();
    assert!(
        ready.contains(&ids::HTUI_ANA_2),
        "an open, untagged item is ready"
    );
    assert!(
        !ready.contains(&needs_cuda),
        "a tag the box has neither probed nor declared holds the item back"
    );
    assert_eq!(
        store
            .missing_tags(needs_cuda, ids::BOX)
            .await
            .expect("the tags read back"),
        vec!["cuda".to_owned()]
    );
    assert!(matches!(
        store.missing_tags(ItemId::new(), ids::BOX).await,
        Err(StoreError::NotFound { entity: "item", .. })
    ));
    assert!(matches!(
        store.missing_tags(needs_cuda, BoxId::new()).await,
        Err(StoreError::NotFound { entity: "box", .. })
    ));

    assert_eq!(
        store
            .active_runs_on_box(ids::BOX)
            .await
            .expect("the count is answered"),
        0,
        "the fixture's only active run has not been claimed"
    );
    let repo = a_repo(&store, "core").await;
    let run = store
        .create_run(graph_run(ids::HTUI_ANA_2, ids::PROJECT_HTUI, vec![repo]))
        .await
        .expect("the run is queued")
        .id;
    let at = Utc::now();
    assert_eq!(
        store
            .claim_run(run, ids::BOX, Uuid::now_v7(), at, TimeDelta::minutes(5),)
            .await
            .expect("the claim is answered"),
        Claim::Admitted
    );
    assert_eq!(
        store
            .active_runs_on_box(ids::BOX)
            .await
            .expect("the count is answered"),
        1
    );
    assert_eq!(
        store
            .overlapping_runs(&[repo])
            .await
            .expect("the read is total")
            .into_iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        vec![run]
    );
    assert!(
        store
            .overlapping_runs(&[RepoId::new()])
            .await
            .expect("the read is total")
            .is_empty()
    );
    assert!(
        store
            .overlapping_runs(&[])
            .await
            .expect("the read is total")
            .is_empty(),
        "an empty scope overlaps nothing (hazard H-10)"
    );
}

/// `ready_items` under `htui` alone, as ids.
async fn ready_htui(store: &MemStore) -> Vec<ItemId> {
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI],
    };
    store
        .ready_items(&scope, ids::BOX)
        .await
        .expect("the read is total")
        .into_iter()
        .map(|row| row.id)
        .collect()
}

/// MOD-12 D4, ANA-2 criterion 22: `ready_items` is queue order, `priority DESC, created_at`,
/// and not the Backlog's key order. `HTUI_ANA_2` is priority 0 with `created_at =
/// demo_at(0, 1)`, earlier than every mint; key order would put it first and the priority-1
/// FEAT between the two priority-0 ones.
#[tokio::test]
async fn ready_items_are_in_queue_order() {
    let clock = Arc::new(TestClock::new());
    let store = MemStore::demo().with_clock(clock.clone());
    let p0a = ready_feat(&store, ItemId::new(), 0).await;
    clock.advance(TimeDelta::seconds(1));
    let p1 = ready_feat(&store, ItemId::new(), 1).await;
    clock.advance(TimeDelta::seconds(1));
    let p0b = ready_feat(&store, ItemId::new(), 0).await;

    assert_eq!(ready_htui(&store).await, [p1, ids::HTUI_ANA_2, p0a, p0b]);
}

/// MOD-12 D4: two items of one priority minted at one instant come back in `ItemId` order,
/// which is Postgres' uuid order. The larger id is minted first, so key order disagrees.
#[tokio::test]
async fn ready_items_break_a_created_at_tie_by_id() {
    let store = MemStore::demo().with_clock(Arc::new(TestClock::new()));
    let high = ItemId::from_uuid(Uuid::from_u128(u128::MAX - 1));
    let low = ItemId::from_uuid(Uuid::from_u128(1));
    ready_feat(&store, high, 0).await;
    ready_feat(&store, low, 0).await;

    assert_eq!(ready_htui(&store).await, [ids::HTUI_ANA_2, low, high]);
}

/// MOD-9 D89: a skill with no version (a hand-written or imported row; `create_skill` always
/// writes v1, so no writer can make one) takes version 1 at the token `0`, and any other token
/// is `NotFound` on the missing version, keyed `"<skill>/v<n>"`.
#[tokio::test]
async fn a_skill_with_no_version_takes_version_one_at_zero() {
    let mut data = crate::fixtures::demo_data();
    let id = crate::model::SkillId::new();
    let at = Utc::now();
    data.skills.push(crate::model::Skill {
        id,
        name: "bare".to_owned(),
        description: String::new(),
        created_by: ids::USER,
        created_at: at,
        updated_at: at,
    });
    let store = MemStore::from_demo(data);
    let version = |body: &str| crate::model::NewSkillVersion {
        body: body.to_owned(),
        source: json!({}),
        created_by: ids::USER,
    };

    let missing = store.add_skill_version(id, 1, version("one")).await;
    match missing {
        Err(StoreError::NotFound {
            entity: "skill_version",
            id: key,
        }) => assert_eq!(key, format!("{id}/v1"), "the missing version is named"),
        other => panic!("a token on a skill with no version is NotFound, got {other:?}"),
    }

    let CasOutcome::Applied(v1) = store
        .add_skill_version(id, 0, version("one"))
        .await
        .expect("append at 0")
    else {
        panic!("the token 0 on a skill with no version applies");
    };
    assert_eq!(
        (v1.skill_id, v1.version, v1.body.as_str()),
        (id, 1, "one"),
        "the first version of a bare skill is v1"
    );
}

/// MOD-139 D6: `create_phase` of `x:plan` and `update_phase` renaming a phase to it are both
/// refused with the planner-suffix sentence, and nothing is written.
#[tokio::test]
async fn a_phase_name_with_the_plan_suffix_is_refused() {
    let store = MemStore::demo();
    let before = store
        .phases(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("the phases read");
    let first = before[0].clone();
    let created = store
        .create_phase(&crate::model::StepGraphPhase {
            id: crate::model::PhaseId::new(),
            position: 99,
            name: "implement:plan".to_owned(),
            ..first.clone()
        })
        .await;
    assert_eq!(
        created,
        Err(StoreError::Constraint(
            crate::store::plan_suffix_phase_name("implement:plan")
        ))
    );
    let renamed = store
        .update_phase(
            first.id,
            first.updated_at,
            crate::model::PhasePatch {
                name: Some("implement:plan".to_owned()),
                ..crate::model::PhasePatch::default()
            },
        )
        .await;
    assert_eq!(
        renamed,
        Err(StoreError::Constraint(
            crate::store::plan_suffix_phase_name("implement:plan")
        ))
    );
    assert_eq!(
        store
            .phases(ids::GRAPH_HTUI_FEAT)
            .await
            .expect("the phases read"),
        before,
        "nothing was written"
    );
}

/// MOD-26 plan D6: `resolve_graph` carries the persona row a phase names, and `None` for every
/// phase that names none.
#[tokio::test]
async fn resolve_graph_fills_the_bound_persona() {
    let store = MemStore::demo();
    let resolved = store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("the graph resolves")
        .expect("FEAT items have a default graph");
    assert_eq!(resolved.graph.id, ids::GRAPH_HTUI_FEAT);
    assert!(
        resolved.phases.iter().all(|row| row.persona.is_none()),
        "no fixture phase is bound"
    );
    let first = resolved.phases[0].phase.clone();
    let reviewer = store
        .personas()
        .await
        .expect("the registry reads")
        .into_iter()
        .find(|row| row.name == "reviewer")
        .expect("the demo registry holds reviewer");
    let CasOutcome::Applied(bound) = store
        .update_phase(
            first.id,
            first.updated_at,
            crate::model::PhasePatch {
                persona: Some(Some(reviewer.id)),
                ..crate::model::PhasePatch::default()
            },
        )
        .await
        .expect("the binding is a valid edit")
    else {
        panic!("the token was read from the store");
    };

    let resolved = store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("the graph resolves")
        .expect("FEAT items have a default graph");
    assert_eq!(resolved.phases[0].phase, bound, "the row as bound");
    assert_eq!(
        resolved.phases[0].persona.as_ref(),
        Some(&reviewer),
        "the bound phase carries the persona row"
    );
    assert!(
        resolved.phases[1..].iter().all(|row| row.persona.is_none()),
        "every other phase carries none"
    );
}

/// MOD-138 D10: `resolve_graph` carries the graph's edges in `graph_edges` order and each
/// phase's `phase_part` rows, read under the same lock as the phases.
#[tokio::test]
async fn resolve_graph_carries_edges_and_parts() {
    let store = MemStore::demo();
    let resolved = store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("the graph resolves")
        .expect("FEAT items have a default graph");
    let body = store
        .graph_body(resolved.graph.id)
        .await
        .expect("the body reads")
        .expect("the graph exists");
    assert!(!resolved.edges.is_empty(), "the seeded graph has edges");
    assert_eq!(
        resolved.edges, body.edges,
        "the edges as `graph_edges` reads them"
    );
    assert!(
        resolved.phases.iter().all(|row| row.parts.is_empty()),
        "no seeded phase divides"
    );

    // A part planted on a phase is carried on that phase alone.
    let phase = resolved.phases[1].phase.id;
    let part = PhasePart {
        phase_id: phase,
        position: 0,
        key: "api".to_owned(),
        title: "The API".to_owned(),
        brief: String::new(),
        owned_paths: vec!["src/api".to_owned()],
        acceptance: None,
        agent_id: None,
        model: None,
        persona_id: None,
    };
    store.write(|state| state.phase_parts.insert((phase, 0), part.clone()));
    let resolved = store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("the graph resolves")
        .expect("FEAT items have a default graph");
    assert_eq!(resolved.phases[1].parts, vec![part], "the planted part");
    assert!(
        resolved
            .phases
            .iter()
            .enumerate()
            .all(|(at, row)| at == 1 || row.parts.is_empty()),
        "every other phase carries none"
    );
}

/// MOD-26 plan D4: a persona's two stamps are the handle's clock, on create and on update.
#[tokio::test]
async fn persona_times_are_the_handles_clock() {
    let clock = TestClock::at(Utc::now() - TimeDelta::days(2));
    // The clock's own reading, which is truncated to the column's microseconds.
    let t = clock.now();
    let store = MemStore::demo().with_clock(Arc::new(clock.clone()));
    let created = store
        .create_persona(crate::model::NewPersona {
            id: crate::model::PersonaId::new(),
            name: "scout".to_owned(),
            description: String::new(),
            body: "You scout.\n".to_owned(),
            tools: crate::model::PersonaTools::default(),
            permission: crate::model::PersonaPermission::default(),
        })
        .await
        .expect("a valid persona is created");
    assert_eq!(
        (created.created_at, created.updated_at),
        (t, t),
        "both stamps are the handle's clock"
    );

    clock.advance(TimeDelta::minutes(5));
    let CasOutcome::Applied(edited) = store
        .update_persona(
            created.id,
            created.updated_at,
            crate::model::PersonaPatch {
                body: Some("You scout ahead.\n".to_owned()),
                ..crate::model::PersonaPatch::default()
            },
        )
        .await
        .expect("a valid edit")
    else {
        panic!("the token was read from the store");
    };
    assert_eq!(
        (edited.created_at, edited.updated_at),
        (t, clock.now()),
        "an edit stamps updated_at only, with the handle's clock"
    );
}

/// MOD-26 M2 D14 (blueprint F-6, B-4): `persona_is_bound` sorts the `(slug, graph, phase)`
/// triples, not the joined strings (`"web-app/x" < "web/x"` as strings, but `"web" <
/// "web-app"` as the first component), counts a duplicate once, names at most five and counts
/// the rest.
#[test]
fn persona_is_bound_sorts_by_the_triple_and_counts_the_rest() {
    let triple = |project: &str, graph: &str, phase: &str| {
        (project.to_owned(), graph.to_owned(), phase.to_owned())
    };
    assert_eq!(
        crate::store::persona_is_bound("reviewer", &[triple("htui", "feature", "review")]),
        "persona `reviewer` is bound to 1 phase (`htui/feature/review`); clear it in \
             Settings \u{203a} Kinds first"
    );
    assert_eq!(
        crate::store::persona_is_bound(
            "reviewer",
            &[
                triple("web-app", "x", "p"),
                triple("web", "x", "p"),
                triple("web", "x", "p")
            ],
        ),
        "persona `reviewer` is bound to 2 phases (`web/x/p`, `web-app/x/p`); clear them in \
             Settings \u{203a} Kinds first",
        "triple order puts `web` before `web-app`, and the duplicate counts once"
    );
    let seven: Vec<(String, String, String)> = ["a", "b", "c", "d", "e", "f", "g"]
        .iter()
        .map(|phase| triple("htui", "feature", phase))
        .collect();
    assert_eq!(
        crate::store::persona_is_bound("architect", &seven),
        "persona `architect` is bound to 7 phases (`htui/feature/a`, `htui/feature/b`, \
             `htui/feature/c`, `htui/feature/d`, `htui/feature/e` and 2 more); clear them in \
             Settings \u{203a} Kinds first"
    );
}
