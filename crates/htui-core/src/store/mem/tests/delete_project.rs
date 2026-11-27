//! `delete_project` across every map, and what it nulls in a surviving row.

use super::*;

/// PRD D13's cascade with no ghost left behind, read straight out of `State`.
///
/// `project_delete_takes_everything_and_says_so` asserts the counts, which is all §6.1 can
/// see: no trait reader returns a `prompt_template`, an `item_key_counter` or a
/// `toolbox_binding` row, and none returns a row that *should* have gone. This walks every map
/// instead, and asserts the second thing a count cannot — that nothing surviving points at
/// something that did not.
#[tokio::test]
async fn delete_project_leaves_no_row_in_any_map() {
    let store = MemStore::demo();
    let gone = ids::PROJECT_HTUI;
    // MOD-42 (F-18): the fixture seeds no relay row, so one of each is staged on `htui` runs.
    assert!(matches!(
        store
            .request_cancel(ids::RUN_2, ids::USER, ids::BOX)
            .await
            .expect("the cancel is written"),
        CancelRequest::Inserted(_)
    ));
    let owner = Uuid::now_v7();
    let staged = PermissionId::new();
    store
        .write(|state| {
            state.lease_owners.insert(ids::RUN_1, owner);
            state.open_permission(
                OpenPermission {
                    id: staged,
                    run_id: ids::RUN_1,
                    run_step_id: ids::STEP_IMPL,
                    session: RelaySessionId::new(),
                    request_id: "req-1".to_owned(),
                    tool_call_id: None,
                    summary: None,
                    options: Vec::new(),
                    owner,
                },
                Utc::now(),
            )
        })
        .expect("the request parks");
    assert_eq!(
        (store.relay_rows().len(), store.command_rows().len()),
        (1, 1),
        "precondition: one relay row of each table"
    );
    // MOD-70 plan D1: a window and a pending follow-up on the same `htui` step, staged.
    let follow_up = crate::model::RunCommandId::new();
    store.write(|state| {
        state.follow_up_windows.insert(
            ids::STEP_IMPL,
            FollowUpWindow {
                run_step_id: ids::STEP_IMPL,
                run_id: ids::RUN_1,
                session: RelaySessionId::new(),
                owner,
                opened_at: Utc::now(),
                closed_at: None,
            },
        );
        state.run_commands.insert(
            follow_up,
            RunCommand {
                id: follow_up,
                run_id: ids::RUN_1,
                kind: RunCommandKind::FollowUp,
                issued_by: ids::USER,
                issued_box: ids::BOX,
                status: RunCommandStatus::Pending,
                resolution: None,
                issued_at: Utc::now(),
                resolved_at: None,
            },
        );
        state.follow_up_payloads.insert(
            follow_up,
            FollowUpPayload {
                run_step_id: ids::STEP_IMPL,
                text: Some("use the smaller fixture".to_owned()),
            },
        );
    });
    assert_eq!(
        (
            store.follow_up_windows().len(),
            store.follow_up_rows().len()
        ),
        (1, 1),
        "precondition: one window and one follow-up"
    );
    // MOD-11 H-21: a claimed `command_run` row on an `htui` step, so the claim map has an
    // entry the cascade must take.
    let queued = NewCommandRun {
        id: CommandRunId::new(),
        run_step_id: ids::STEP_R2_PRD,
        box_id: ids::BOX,
        class: "build".to_owned(),
        command: "make".to_owned(),
        cwd: "/srv".to_owned(),
        status: CommandRunStatus::Queued,
        exit_code: None,
        output: None,
        queued_at: Utc::now(),
        started_at: None,
        finished_at: None,
    };
    store.enqueue_command(queued.clone()).await.expect("queued");
    assert!(
        store
            .claim_command(queued.id, Uuid::now_v7(), 1)
            .await
            .expect("claimed")
            .is_some(),
        "precondition: one claimed command run"
    );
    assert_eq!(
        store.read(|state| state.command_claims.len()),
        1,
        "precondition: its claim"
    );
    // MOD-137 D6, D8: an edge and a part on the project's graphs, staged, so both new maps
    // have a row the cascade must take.
    store.write(|state| {
        let graph = state
            .graphs
            .values()
            .find(|row| row.scope == GraphScope::Project(gone))
            .map(|row| row.id)
            .expect("the project has a graph");
        let phases = state.phase_rows(graph);
        let (from, to) = (phases[0].id, phases[1].id);
        let edge = EdgeId::new();
        state.edges.insert(
            edge,
            StepGraphEdge {
                id: edge,
                graph_id: graph,
                from,
                to,
                kind: EdgeKind::Next,
                predicate: None,
                loop_limit: None,
            },
        );
        state.phase_parts.insert(
            (from, 0),
            PhasePart {
                phase_id: from,
                position: 0,
                key: "core".to_owned(),
                title: "Core".to_owned(),
                brief: String::new(),
                owned_paths: Vec::new(),
                acceptance: None,
                agent_id: None,
                model: None,
                persona_id: None,
            },
        );
    });
    // MOD-163 plan D8: no fixture seeds a memory row (plan D10), so one entry with one amend
    // is staged on `htui` and one entry on `agy`, through the trait.
    let scrubber = crate::scrub::MinimalScrubber::new(Vec::<String>::new());
    let memory = |subject: &str| crate::model::NewMemoryEntry {
        id: crate::model::MemoryEntryId::new(),
        kind: crate::model::MemoryKind::Fact,
        subject: crate::model::MemorySubject::new(subject, &scrubber).expect("a subject"),
        body: crate::model::MemoryBody::new("Staged for the delete.", &scrubber).expect("a body"),
        created_by: ids::USER,
        box_id: Some(ids::BOX),
    };
    let doomed = store
        .create_memory_entry(gone, memory("Doomed"))
        .await
        .expect("the htui entry");
    store
        .amend_memory_entry(
            doomed.id,
            1,
            crate::model::MemoryPatch {
                author_id: ids::USER,
                box_id: Some(ids::BOX),
                ..crate::model::MemoryPatch::default()
            },
        )
        .await
        .expect("the htui amend");
    let kept = store
        .create_memory_entry(ids::PROJECT_AGY, memory("Kept"))
        .await
        .expect("the agy entry");
    assert_eq!(
        store.read(|state| (state.memory_entries.len(), state.memory_revisions.len())),
        (2, 3),
        "precondition: two entries, three revisions"
    );
    // MOD-167 M2 plan S1: each entry holds one near-duplicate check, naming the other as its
    // neighbour; the doomed entry's goes with it, the kept entry's stays.
    for (entry, neighbour) in [(doomed.id, kept.id), (kept.id, doomed.id)] {
        crate::store::MemoryNeighbourStore::record_memory_neighbours(
            &store,
            &crate::model::MemoryNeighbourCheck {
                entry,
                version: 1,
                collection: crate::model::IndexedCollection::Global,
                embedder: serde_json::json!({ "model": "staged" }),
                neighbours: vec![crate::model::MemoryNeighbourScore {
                    entry: neighbour,
                    cosine: 0.5,
                }],
            },
        )
        .await
        .expect("the staged check");
    }
    assert_eq!(
        store.read(|state| state.memory_neighbour_checks.len()),
        2,
        "precondition: two checks"
    );
    // MOD-139 plan D5: no fixture seeds a `run_plan` row (D8), so one is staged on an `htui`
    // run under one of its steps.
    store.write(|state| {
        let at = Utc::now();
        state.run_plans.push(crate::model::RunPlan {
            id: crate::model::RunPlanId::new(),
            run_id: ids::RUN_1,
            revision: 0,
            planner_step_id: ids::STEP_IMPL,
            scope: crate::model::PlanScope::Parts,
            status: crate::model::PlanStatus::Proposed,
            base_position: 5,
            base_refs: None,
            body: serde_json::json!({"parts": []}),
            digest: "sha256:staged".to_owned(),
            created_at: at,
            updated_at: at,
        });
    });
    assert_eq!(
        store.read(|state| state.run_plans.len()),
        1,
        "precondition: one run plan"
    );
    // MOD-122 M3 plan D7 (blueprint F5): the staged request above wrote a `permission`; a
    // failed run adds a failure, on the run's step.
    store
        .fail_run(ids::RUN_2, "verify failed", Utc::now())
        .await
        .expect("the queued run fails");
    assert_eq!(
        store.read(|state| {
            state
                .activity
                .iter()
                .map(|row| row.event.kind)
                .collect::<Vec<_>>()
        }),
        [ActivityKind::Permission, ActivityKind::RunFailed],
        "precondition: one needs-you event and one failure of the project"
    );
    // MOD-128 M1 plan D13: the tools catalogue is seeded (idempotent, so harmless on a demo
    // that seeds it) and an entry switch is staged on `htui` and on `agy`.
    store
        .seed_bundled_bundles()
        .expect("the demo user authors the seed");
    let entry = store
        .read(|state| state.bundle_entries.keys().next().cloned())
        .expect("the seed stores an entry");
    for project in [gone, ids::PROJECT_AGY] {
        crate::store::BundleStore::set_bundle_switch(&store, project, &entry, None, Some(true))
            .await
            .expect("the switch is stored");
    }
    assert_eq!(
        store.read(|state| state.bundle_switches.len()),
        2,
        "precondition: one switch per project"
    );
    store.delete_project(gone).await.expect("the delete lands");

    store.read(|state| {
        assert!(!state.projects.contains_key(&gone), "the project itself");
        assert!(
            state
                .bundle_switches
                .keys()
                .all(|(project, _, _)| *project != gone)
                && state.bundle_switches.len() == 1,
            "bundle_switch goes with its project, another project's stays (MOD-128 M1 D13)"
        );
        assert_eq!(
            state.activity.len(),
            1,
            "only the failure survives: {:?}",
            state.activity
        );
        assert!(
            state.activity.iter().all(|row| {
                let event = &row.event;
                event.kind.class() == ActivityClass::Failure
                    && (
                        event.project,
                        event.item,
                        event.run,
                        event.step,
                        event.permission,
                    ) == (None, None, None, None, None)
                    && event.project_slug == "htui"
                    && event.item_key.as_deref() == Some("FEAT-3")
            }),
            "every surviving event is a failure with every reference cleared and its copies \
                 kept (MOD-122 M3 plan D7): {:?}",
            state.activity
        );
        assert!(
            state
                .edges
                .values()
                .all(|edge| state.graphs.contains_key(&edge.graph_id)),
            "step_graph_edge goes with its graph (MOD-137 D6); the other projects keep \
                 their seeded edges (D9)"
        );
        assert!(
            state.phase_parts.is_empty(),
            "phase_part goes with its phase (MOD-137 D8)"
        );
        assert!(
            state.run_plans.is_empty(),
            "run_plan goes with its run (MOD-139 D5)"
        );
        assert!(
            state
                .permissions
                .values()
                .all(|p| state.runs.contains_key(&p.row.run_id))
                && !state.permissions.contains_key(&staged),
            "step_permission goes with its run (MOD-42 plan D1)"
        );
        assert!(
            state
                .run_commands
                .values()
                .all(|c| state.runs.contains_key(&c.run_id))
                && state.run_commands.is_empty(),
            "run_command goes with its run (MOD-42 plan D1)"
        );
        assert!(
            state.follow_up_windows.is_empty() && state.follow_up_payloads.is_empty(),
            "follow_up_window and a follow-up's payload go with the run (MOD-70 plan D1)"
        );
        assert!(
            state
                .command_claims
                .keys()
                .all(|id| state.command_runs.contains_key(id))
                && state.command_claims.is_empty(),
            "a command_run's claim goes with its row (MOD-11 H-21)"
        );
        assert!(
            state.kinds.values().all(|row| row.project_id != gone),
            "item_kind"
        );
        assert!(
            state
                .graphs
                .values()
                .all(|row| row.scope != GraphScope::Project(gone)),
            "step_graph"
        );
        assert!(
            state.templates.iter().all(|row| row.project_id != gone),
            "prompt_template"
        );
        assert!(
            state
                .skill_bindings
                .iter()
                .all(|row| row.project_id != Some(gone)),
            "skill_binding"
        );
        assert!(
            state.repos.values().all(|row| row.project_id != gone),
            "repo"
        );
        assert!(
            state.item_key_counter.keys().all(|(id, _)| *id != gone),
            "item_key_counter is keyed by (project, prefix) and goes with the project"
        );
        assert!(
            state.items.values().all(|row| row.project_id != gone),
            "item"
        );
        assert!(state.runs.values().all(|row| row.project_id != gone), "run");
        assert!(
            state
                .workspace_projects
                .iter()
                .all(|row| row.project_id != gone),
            "workspace_project"
        );

        // Nothing that survived points at something that did not: the count could be right and
        // the cascade still leave a note on an item that is gone.
        assert!(
            state
                .phases
                .iter()
                .all(|row| state.graphs.contains_key(&row.graph_id)),
            "every surviving phase has a surviving graph"
        );
        assert!(
            state
                .revisions
                .keys()
                .all(|(item, _)| state.items.contains_key(item)),
            "every surviving revision has a surviving item"
        );
        assert!(
            state
                .notes
                .iter()
                .all(|row| state.items.contains_key(&row.item_id)),
            "every surviving note has a surviving item"
        );
        assert!(
            state
                .documents
                .iter()
                .all(|row| state.items.contains_key(&row.item_id)),
            "every surviving document has a surviving item"
        );
        assert!(
            state
                .links
                .iter()
                .all(|row| state.items.contains_key(&row.from_item_id)
                    && state.items.contains_key(&row.to_item_id)),
            "every surviving link has both ends, tombstones included: this is what takes the \
                 fixture's cross-project edge from agy:FEAT-1 to htui:FEAT-2"
        );
        assert!(
            state
                .steps
                .values()
                .all(|row| state.runs.contains_key(&row.run_id)),
            "every surviving step has a surviving run"
        );
        assert!(
            state
                .events
                .iter()
                .all(|row| state.steps.contains_key(&row.run_step_id)),
            "every surviving event has a surviving step"
        );
        assert!(
            state
                .step_trees
                .keys()
                .all(|(step, _)| state.steps.contains_key(step))
                && state
                    .step_commits
                    .keys()
                    .all(|(step, _)| state.steps.contains_key(step)),
            "every surviving tree and commit has a surviving step (MOD-4's two new maps; the \
                 fixture seeds neither, so `trees_and_commits_upsert_on_their_repo_key_and_the_\
                 delete_counts_them` is where they are populated first)"
        );
        assert!(
            state
                .repo_box_paths
                .iter()
                .all(|row| state.repos.contains_key(&row.repo_id)),
            "every surviving repo path has a surviving repo"
        );
        // MOD-38 blueprint §4.4: the six requirement tables go with the project too.
        assert!(
            !state.requirement_specs.contains_key(&gone)
                && state
                    .requirement_areas
                    .values()
                    .all(|row| row.project_id != gone)
                && state
                    .requirements
                    .values()
                    .all(|row| row.project_id != gone),
            "requirement_spec, requirement_area and requirement"
        );
        assert!(
            state
                .requirement_key_counter
                .keys()
                .all(|area| state.requirement_areas.contains_key(area)),
            "every surviving requirement counter has a surviving area"
        );
        assert!(
            state
                .requirement_revisions
                .iter()
                .all(|row| state.requirements.contains_key(&row.requirement_id)),
            "every surviving requirement revision has a surviving requirement"
        );
        assert!(
            state.item_requirements.iter().all(|row| {
                state.items.contains_key(&row.item_id)
                    && state.requirements.contains_key(&row.requirement_id)
            }),
            "every surviving citation has both ends, tombstones included"
        );
        // MOD-163 plan D8: the memory entries and their revisions go with the project too.
        assert!(
            state
                .memory_entries
                .values()
                .all(|row| row.project_id != gone),
            "memory_entry"
        );
        assert!(
            state
                .memory_revisions
                .iter()
                .all(|row| state.memory_entries.contains_key(&row.entry_id)),
            "every surviving memory revision has a surviving entry"
        );
        // MOD-167 M2 plan S1: a check goes with its entry (`ON DELETE CASCADE`), and only with it.
        assert_eq!(
            state
                .memory_neighbour_checks
                .keys()
                .map(|(entry, _, _)| *entry)
                .collect::<Vec<_>>(),
            vec![kept.id],
            "memory_neighbour_check: the kept entry's check stays, the doomed entry's went"
        );
        assert_eq!(
            (
                state.memory_entries.get(&kept.id),
                state
                    .memory_revisions
                    .iter()
                    .filter(|row| row.entry_id == kept.id)
                    .count(),
            ),
            (Some(&kept), 1),
            "agy's entry and its revision survive"
        );

        // …and what a project delete is not: the workspace, its sibling projects, and every
        // table `0001_init.sql` does not cascade from `project`.
        assert!(
            state.workspaces.contains_key(&ids::WORKSPACE_PLATFORM),
            "the workspace survives losing a project (D4)"
        );
        assert!(
            state.projects.contains_key(&ids::PROJECT_AGY)
                && state.projects.contains_key(&ids::PROJECT_VULKAN),
            "sibling projects are untouched"
        );
        assert!(
            !state.skills.is_empty()
                && !state.skill_versions.is_empty()
                && !state.users.is_empty()
                && !state.boxes.is_empty()
                && !state.box_tools.is_empty()
                && !state.agents.is_empty()
                && !state.personas.is_empty(),
            "skill, skill_version, app_user, box, box_tool, agent and persona are not below a \
                 project"
        );
    });
}

/// MOD-118 M3 D1: a batch refused on its last element leaves `State` as it found it: the
/// requirements, both counters and the revision log, though earlier elements had moved each
/// of them before the refusal.
#[tokio::test]
async fn a_refused_batch_leaves_the_revisions_and_counters_as_they_were() {
    let store = MemStore::demo();
    let snapshot = |store: &MemStore| {
        store.read(|state| {
            let mut requirements: Vec<_> = state.requirements.values().cloned().collect();
            requirements.sort_by_key(|row| row.id);
            (
                requirements,
                state.requirement_key_counter.clone(),
                state.requirement_child_counter.clone(),
                state.requirement_revisions.len(),
            )
        })
    };
    let new = |body: &str, refines_id: Option<RequirementId>| NewRequirement {
        id: RequirementId::new(),
        body: body.to_owned(),
        rationale: String::new(),
        priority: Priority::Must,
        created_by: ids::USER,
        box_id: None,
        refines_id,
    };
    let before = snapshot(&store);

    let head = new("A new top-level requirement.", None);
    let head_id = head.id;
    let refused = store
        .mint_requirements(vec![
            (ids::AREA_ENT, head),
            (
                ids::AREA_ENT,
                new("Nested under the new one.", Some(head_id)),
            ),
            (
                ids::AREA_ENT,
                new("Nested under R-ENT-1.", Some(ids::REQ_ENT_1)),
            ),
            (RequirementAreaId::new(), new("In no area.", None)),
        ])
        .await;
    assert!(
        matches!(
            refused,
            Err(StoreError::NotFound {
                entity: "requirement_area",
                ..
            })
        ),
        "the unknown area refuses the batch, got {refused:?}"
    );
    assert_eq!(
        snapshot(&store),
        before,
        "no row, counter or revision of the refused batch survives"
    );

    let landed = store
        .mint_requirements(vec![(ids::AREA_ENT, new("After the refusal.", None))])
        .await
        .expect("a batch of one lands");
    assert_eq!(
        landed
            .iter()
            .map(|row| row.key.as_str())
            .collect::<Vec<_>>(),
        ["R-ENT-3"],
        "the refused batch burned no number"
    );
    assert_eq!(
        store.read(|state| state.requirement_revisions.len()),
        before.3 + 1,
        "and the one that landed wrote its revision 1"
    );
}

/// MOD-38 blueprint §4.4: a revision in a surviving project that names a deleted item as its
/// deciding item keeps the row and loses the reference, as `ON DELETE SET NULL` does on
/// `requirement_revision.amended_by_item_id`; the deciding item's own citation goes with it.
#[tokio::test]
async fn delete_project_nulls_a_surviving_revisions_deciding_item() {
    let store = MemStore::demo();
    let area = store
        .create_requirement_area(NewRequirementArea {
            id: RequirementAreaId::new(),
            project_id: ids::PROJECT_AGY,
            code: "API".to_owned(),
            title: "API".to_owned(),
            description: String::new(),
            position: 0,
        })
        .await
        .expect("agy takes an area");
    let minted = store
        .mint_requirement(
            area.id,
            NewRequirement {
                id: RequirementId::new(),
                body: "Decided in another project.".to_owned(),
                rationale: String::new(),
                priority: Priority::Must,
                created_by: ids::USER,
                box_id: None,
                refines_id: None,
            },
        )
        .await
        .expect("the mint lands");
    let amended = store
        .amend_requirement(
            minted.id,
            1,
            RequirementPatch {
                body: Some("Amended by htui:FEAT-3.".to_owned()),
                author_id: ids::USER,
                reason: "amended".to_owned(),
                ..RequirementPatch::default()
            },
            ids::HTUI_FEAT_3,
        )
        .await
        .expect("the amend lands");
    assert!(
        matches!(amended, RequirementUpdate::Updated(ref row) if row.version == 2),
        "precondition: {amended:?}"
    );

    let report = store
        .delete_project(ids::PROJECT_HTUI)
        .await
        .expect("the delete lands");
    assert_eq!(
        report.item_requirements, 6,
        "the fixture's five citations plus FEAT-3's `amends` of the agy requirement"
    );

    let revisions = store
        .requirement_revisions(minted.id)
        .await
        .expect("a read")
        .expect("MemStore keeps revisions");
    assert_eq!(
        revisions
            .iter()
            .map(|row| (row.version, row.amended_by_item_id))
            .collect::<Vec<_>>(),
        vec![(1, None), (2, None)],
        "revision 2 survives, and no longer names the deleted item"
    );
    assert_eq!(
        store
            .requirement(minted.id)
            .await
            .expect("a read")
            .map(|row| row.version),
        Some(2),
        "the agy requirement itself is untouched"
    );
    assert_eq!(
        store.requirement_coverage(minted.id).await.expect("a read"),
        Vec::new(),
        "the deleted item's citation went with it"
    );
}

/// MOD-38: a citation between two surviving rows keeps itself and loses a proposing step of
/// the deleted project, as `ON DELETE SET NULL` does on
/// `item_requirement.proposed_by_step_id`, whose UPDATE also moves `updated_at`.
#[tokio::test]
async fn delete_project_nulls_a_surviving_citations_proposing_step() {
    let store = MemStore::demo();
    let area = store
        .create_requirement_area(NewRequirementArea {
            id: RequirementAreaId::new(),
            project_id: ids::PROJECT_AGY,
            code: "API".to_owned(),
            title: "API".to_owned(),
            description: String::new(),
            position: 0,
        })
        .await
        .expect("agy takes an area");
    let minted = store
        .mint_requirement(
            area.id,
            NewRequirement {
                id: RequirementId::new(),
                body: "Proposed by an htui step.".to_owned(),
                rationale: String::new(),
                priority: Priority::Must,
                created_by: ids::USER,
                box_id: None,
                refines_id: None,
            },
        )
        .await
        .expect("the mint lands");
    let cited = store
        .cite(
            ids::AGY_FEAT_1,
            minted.id,
            CitationKind::Addresses,
            Some(ids::STEP_IMPL),
        )
        .await
        .expect("the cite lands");
    assert_eq!(
        cited.proposed_by_step_id,
        Some(ids::STEP_IMPL),
        "precondition"
    );

    store
        .delete_project(ids::PROJECT_HTUI)
        .await
        .expect("the delete lands");

    let row = store
        .write(|state| {
            state
                .item_requirements
                .iter()
                .find(|row| row.item_id == ids::AGY_FEAT_1 && row.requirement_id == minted.id)
                .cloned()
        })
        .expect("the agy citation survives");
    assert_eq!(
        row.proposed_by_step_id, None,
        "the citation no longer names the deleted step"
    );
    assert!(
        row.updated_at > cited.updated_at,
        "the SET NULL moved updated_at, as the Postgres trigger does"
    );
}
