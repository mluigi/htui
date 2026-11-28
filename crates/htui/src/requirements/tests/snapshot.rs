//! The `snapshot` topic of `tests`.
#![cfg(test)]

use super::*;

#[tokio::test]
async fn the_read_answers_every_scope_project_in_scope_order() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    assert_eq!(scope.project_ids, vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);

    let snapshot = read(&backend, &scope).await;

    assert!(snapshot.is_for(&scope));
    assert!(snapshot.writable, "a memory store has a writer");
    let order: Vec<ProjectId> = snapshot.projects.iter().map(|p| p.project_id).collect();
    assert_eq!(
        order, scope.project_ids,
        "one entry per scope project, in order"
    );

    let htui = snapshot.project(ids::PROJECT_HTUI).expect("htui");
    assert_eq!(
        htui.spec.as_ref().map(|spec| spec.owner_id),
        Some(ids::USER)
    );
    let codes: Vec<&str> = htui.areas.iter().map(|a| a.code.as_str()).collect();
    assert_eq!(codes, ["ENT", "STO"]);
    assert_eq!(
        keys(&snapshot, ids::PROJECT_HTUI),
        ["R-ENT-1", "R-ENT-2", "R-STO-1"]
    );
    assert!(htui.maintainer, "this user owns htui's spec");
    let ent: Vec<&str> = htui
        .in_area(ids::AREA_ENT)
        .map(|row| row.key.as_str())
        .collect();
    assert_eq!(ent, ["R-ENT-1", "R-ENT-2"]);
    assert_eq!(
        snapshot
            .requirement(ids::REQ_STO_1)
            .map(|row| row.key.as_str()),
        Some("R-STO-1")
    );
    assert_eq!(
        snapshot.area(ids::AREA_STO).map(|row| row.code.as_str()),
        Some("STO")
    );

    let agy = snapshot.project(ids::PROJECT_AGY).expect("agy");
    assert_eq!(agy.spec, None);
    let codes: Vec<&str> = agy.areas.iter().map(|a| a.code.as_str()).collect();
    assert_eq!(codes, ["DRV"], "agy's split of W-PLT-1 (MOD-118 M1 D15)");
    assert_eq!(
        keys(&snapshot, ids::PROJECT_AGY),
        ["R-DRV-1", "R-DRV-1.1", "R-DRV-1.2"]
    );
    assert!(agy.maintainer, "a project with no spec is anyone's");

    let other = Scope {
        workspace_id: scope.workspace_id,
        project_ids: vec![ids::PROJECT_AGY, ids::PROJECT_HTUI],
    };
    assert!(!snapshot.is_for(&other), "the order is part of the scope");
}

/// MOD-118 M1 D1: the scope row's requirements ride beside the members', never among them.
#[tokio::test]
async fn the_snapshot_holds_the_workspace_requirements_beside_its_projects() {
    let backend = demo();
    let scope = platform_scope(&backend).await;

    let snapshot = read(&backend, &scope).await;

    assert_eq!(snapshot.workspace_id, ids::WORKSPACE_PLATFORM);
    let workspace = snapshot
        .workspace
        .as_ref()
        .expect("Platform has a scope row");
    assert_eq!(workspace.project_id, ids::PROJECT_SCOPE_PLATFORM);
    let held: Vec<&str> = workspace
        .requirements
        .iter()
        .map(|row| row.key.as_str())
        .collect();
    assert_eq!(held, ["W-PLT-1", "W-PLT-1.1"]);
    let codes: Vec<&str> = workspace.areas.iter().map(|a| a.code.as_str()).collect();
    assert_eq!(codes, ["PLT"]);
    let order: Vec<ProjectId> = snapshot.projects.iter().map(|p| p.project_id).collect();
    assert_eq!(order, [ids::PROJECT_HTUI, ids::PROJECT_AGY], "members only");
    assert!(snapshot.outside.is_empty() && snapshot.outside_owners.is_empty());

    assert_eq!(
        snapshot.owner_of(ids::REQ_PLT_1),
        Some(None),
        "the scope row's"
    );
    assert_eq!(
        snapshot.owner_of(ids::REQ_DRV_1),
        Some(Some(ids::PROJECT_AGY))
    );
    assert_eq!(snapshot.owner_of(RequirementId::new()), None);
    assert_eq!(
        snapshot
            .requirement(ids::REQ_PLT_1_1)
            .map(|row| row.key.as_str()),
        Some("W-PLT-1.1")
    );
    let refining: Vec<&str> = snapshot
        .refinements(ids::REQ_PLT_1)
        .map(|row| row.key.as_str())
        .collect();
    assert_eq!(
        refining,
        ["W-PLT-1.1", "R-DRV-1"],
        "the child, then the split"
    );
    let refining: Vec<&str> = snapshot
        .refinements(ids::REQ_DRV_1)
        .map(|row| row.key.as_str())
        .collect();
    assert_eq!(refining, ["R-DRV-1.1", "R-DRV-1.2"]);

    // D15's expected coverage.
    let state = |id| snapshot.states.get(&id).copied();
    assert_eq!(state(ids::REQ_DRV_1_1), Some(CoverageState::InProgress));
    assert_eq!(state(ids::REQ_DRV_1_2), Some(CoverageState::Open));
    assert_eq!(state(ids::REQ_DRV_1), Some(CoverageState::InProgress));
    assert_eq!(state(ids::REQ_PLT_1_1), Some(CoverageState::Open));
    assert_eq!(state(ids::REQ_PLT_1), Some(CoverageState::InProgress));
    let cited: Vec<&str> = snapshot.coverage[&ids::REQ_DRV_1_1]
        .iter()
        .map(|row| row.item.key.as_str())
        .collect();
    assert_eq!(cited, ["FIX-1"]);
}

/// MOD-118 M1 D2, D3: the batch citations and the derived states are what the per-row reads
/// and the store walk answer, for every row held.
#[tokio::test]
async fn the_snapshot_s_states_are_the_store_walk_s() {
    let backend = demo();
    let scope = platform_scope(&backend).await;

    let snapshot = read(&backend, &scope).await;

    let held: Vec<RequirementId> = snapshot
        .workspace
        .iter()
        .chain(&snapshot.projects)
        .flat_map(|entry| entry.requirements.iter().map(|row| row.id))
        .collect();
    assert_eq!(held.len(), 3 + 2 + 3, "htui's, Platform's and agy's");
    for id in held {
        let walk = requirement_coverage_state(&backend, id)
            .await
            .expect("the walk");
        assert_eq!(snapshot.states.get(&id), Some(&walk), "{id}");
        let rows = backend.requirement_coverage(id).await.expect("coverage");
        assert_eq!(
            snapshot.coverage.get(&id).cloned().unwrap_or_default(),
            rows,
            "{id}"
        );
    }
}

/// R1 F7: a scope-row requirement refined by a project no longer in the workspace (agy leaves
/// Platform after `R-DRV-1` split `W-PLT-1`) still reads as the store walk does: the refiner
/// is read for the states though no entry holds it, and is drawn nowhere.
#[tokio::test]
async fn a_refiner_outside_the_workspace_still_decides_the_state() {
    let mut data = fixtures::demo_data();
    data.workspace_projects.retain(|row| {
        !(row.workspace_id == ids::WORKSPACE_PLATFORM && row.project_id == ids::PROJECT_AGY)
    });
    let backend = Backend::memory(MemStore::from_demo(data));
    let scope = platform_scope(&backend).await;
    assert_eq!(scope.project_ids, [ids::PROJECT_HTUI], "agy left Platform");

    let snapshot = read(&backend, &scope).await;

    assert_eq!(snapshot.owner_of(ids::REQ_DRV_1), None, "agy is not held");
    assert!(snapshot.outside.is_empty(), "{:?}", snapshot.outside);
    let held: Vec<RequirementId> = snapshot
        .workspace
        .iter()
        .chain(&snapshot.projects)
        .flat_map(|entry| entry.requirements.iter().map(|row| row.id))
        .collect();
    assert!(held.contains(&ids::REQ_PLT_1), "{held:?}");
    for id in held {
        let walk = requirement_coverage_state(&backend, id)
            .await
            .expect("the walk");
        assert_eq!(snapshot.states.get(&id), Some(&walk), "{id}");
    }
    assert_eq!(
        snapshot.states.get(&ids::REQ_PLT_1),
        Some(&CoverageState::InProgress)
    );
}

/// MOD-118 M1 D1, D13: a held row refining another workspace's `W-` holds that parent in
/// `outside`, its owning workspace named.
#[tokio::test]
async fn a_parent_of_another_workspace_is_held_outside() {
    let backend = demo();
    let writer = backend.writer().expect("a memory store has a writer");
    let area = RequirementAreaId::new();
    writer
        .create_requirement_area(NewRequirementArea {
            id: area,
            project_id: ids::PROJECT_SCOPE_GRAPHICS,
            code: "GFX".to_owned(),
            title: "Graphics".to_owned(),
            description: String::new(),
            position: 0,
        })
        .await
        .expect("an area of the Graphics scope row");
    let new = |refines_id| NewRequirement {
        id: RequirementId::new(),
        body: "Frames are paced.".to_owned(),
        rationale: String::new(),
        priority: Priority::Must,
        created_by: ids::USER,
        box_id: None,
        refines_id,
    };
    let parent = writer
        .mint_requirement(area, new(None))
        .await
        .expect("a Graphics W- requirement");
    writer
        .upsert_workspace_project(&WorkspaceProject {
            workspace_id: ids::WORKSPACE_GRAPHICS,
            project_id: ids::PROJECT_AGY,
            position: 1,
        })
        .await
        .expect("agy joins Graphics");
    let split = writer
        .mint_requirement(ids::AREA_DRV, new(Some(parent.id)))
        .await
        .expect("agy refines a workspace of its own");
    let scope = platform_scope(&backend).await;

    let snapshot = read(&backend, &scope).await;

    let outside: Vec<&str> = snapshot
        .outside
        .iter()
        .map(|row| row.key.as_str())
        .collect();
    assert_eq!(outside, [parent.key.as_str()]);
    assert_eq!(
        snapshot.outside_owners.get(&parent.id),
        Some(&(ids::WORKSPACE_GRAPHICS, "Graphics".to_owned()))
    );
    assert_eq!(snapshot.owner_of(parent.id), None, "in no entry");
    assert_eq!(
        snapshot.requirement(parent.id).map(|row| row.id),
        Some(parent.id)
    );
    assert_eq!(snapshot.owner_of(split.id), Some(Some(ids::PROJECT_AGY)));
    assert_eq!(snapshot.states.get(&split.id), Some(&CoverageState::Open));
    assert_eq!(
        snapshot.states.get(&parent.id),
        Some(&CoverageState::Open),
        "decided by the split held"
    );
}

/// MOD-118 M1 D1: two workspaces with equal (empty) project lists never take each other's
/// reply.
#[tokio::test]
async fn is_for_tells_two_empty_workspaces_apart() {
    let backend = demo();
    let empty = |workspace_id| Scope {
        workspace_id,
        project_ids: Vec::new(),
    };

    let snapshot = read(&backend, &empty(ids::WORKSPACE_PLATFORM)).await;

    assert!(snapshot.is_for(&empty(ids::WORKSPACE_PLATFORM)));
    assert!(!snapshot.is_for(&empty(ids::WORKSPACE_GRAPHICS)));
}
