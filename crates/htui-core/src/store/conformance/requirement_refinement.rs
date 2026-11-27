//! MOD-149 keys and refinement, and MOD-118 M3 batch mint.

use super::*;

// ---- MOD-149: requirement keys, nesting and cross-owner refinement (plan D2-D9) -------------

/// A refining request: [`new_requirement`] with `refines_id` set.
pub(super) fn refining(body: &str, parent: Option<RequirementId>) -> NewRequirement {
    NewRequirement {
        refines_id: parent,
        ..new_requirement(body)
    }
}

/// A `Constraint` carrying exactly `sentence`, or a panic naming the case and what was tried.
pub(super) fn refused_with<T: core::fmt::Debug>(
    case: &str,
    outcome: Result<T, StoreError>,
    sentence: &str,
    what: &str,
) {
    match outcome {
        Err(StoreError::Constraint(message)) => {
            assert_eq!(message, sentence, "{case}: {what}: the refusal's sentence")
        }
        other => panic!("{case}: {what} is Constraint, got {other:?}"),
    }
}

/// The project's requirement keys in list order.
pub(super) async fn requirement_keys<S: WriteStore>(
    store: &S,
    project: ProjectId,
    case: &str,
) -> Vec<String> {
    store
        .requirements(project, &RequirementFilter::default())
        .await
        .expect(case)
        .into_iter()
        .map(|row| row.key)
        .collect()
}

/// An area `ORCH` in Platform's scope row and its first requirement, `W-ORCH-1`.
pub(super) async fn platform_orch<S: WriteStore>(
    store: &S,
    case: &str,
) -> (RequirementAreaId, Requirement) {
    let area = store
        .create_requirement_area(new_area(ids::PROJECT_SCOPE_PLATFORM, "ORCH", 1))
        .await
        .expect(case);
    let first = store
        .mint_requirement(area.id, new_requirement("The workspace runs every member."))
        .await
        .expect(case);
    (area.id, first)
}

/// An area in `project` with `code`, at position 1.
pub(super) async fn area_in<S: WriteStore>(
    store: &S,
    project: ProjectId,
    code: &str,
    case: &str,
) -> RequirementAreaId {
    store
        .create_requirement_area(new_area(project, code, 1))
        .await
        .expect(case)
        .id
}

/// MOD-149 D2: a requirement minted in a workspace's scope row is keyed `W-`, numbered by its
/// area's counter like any other.
pub(super) async fn requirement_mint_in_a_scope_row_keys_w<S: WriteStore>(store: &S) {
    const CASE: &str = "requirement_mint_in_a_scope_row_keys_w";

    let (area, first) = platform_orch(store, CASE).await;
    assert_eq!(
        (
            first.key.as_str(),
            first.number,
            first.refines_id,
            first.child_number,
            first.project_id,
            first.area_id,
            first.area_code.as_str(),
        ),
        (
            "W-ORCH-1",
            Some(1),
            None,
            None,
            ids::PROJECT_SCOPE_PLATFORM,
            area,
            "ORCH"
        ),
        "{CASE}: a scope row's requirement is W-, top-level"
    );
    assert!(
        Requirement::key_is_valid(&first.key),
        "{CASE}: the key matches the CHECK"
    );
    assert_eq!(
        store.requirement(first.id).await.expect(CASE),
        Some(first.clone()),
        "{CASE}: the mint reads back as it was returned"
    );
    let second = store
        .mint_requirement(area, new_requirement("A second one."))
        .await
        .expect(CASE);
    assert_eq!(
        (second.key.as_str(), second.number),
        ("W-ORCH-2", Some(2)),
        "{CASE}: the area counter moves on"
    );
}

/// MOD-149 D2, D4, D5: a child nested under a requirement of its own project is
/// `{parent.key}.{n}`, numbered per parent and never from the area counter; a child asked in
/// another area is refused before any counter moves.
pub(super) async fn requirement_nested_child_keys_parent_dot_n<S: WriteStore>(store: &S) {
    const CASE: &str = "requirement_nested_child_keys_parent_dot_n";

    let first = store
        .mint_requirement(
            ids::AREA_ENT,
            refining("The first split.", Some(ids::REQ_ENT_1)),
        )
        .await
        .expect(CASE);
    assert_eq!(
        (
            first.key.as_str(),
            first.number,
            first.child_number,
            first.area_code.as_str(),
            first.area_id,
            first.project_id,
            first.refines_id,
        ),
        (
            "R-ENT-1.1",
            None,
            Some(1),
            "ENT",
            ids::AREA_ENT,
            ids::PROJECT_HTUI,
            Some(ids::REQ_ENT_1)
        ),
        "{CASE}: the first child of R-ENT-1"
    );
    assert!(first.is_nested(), "{CASE}: a child is nested");
    assert_eq!(
        store.requirement(first.id).await.expect(CASE),
        Some(first.clone()),
        "{CASE}: the child reads back as it was returned"
    );
    let second = store
        .mint_requirement(
            ids::AREA_ENT,
            refining("The second split.", Some(ids::REQ_ENT_1)),
        )
        .await
        .expect(CASE);
    assert_eq!(
        (second.key.as_str(), second.child_number),
        ("R-ENT-1.2", Some(2)),
        "{CASE}: the parent's counter moves on"
    );
    let grandchild = store
        .mint_requirement(ids::AREA_ENT, refining("Split again.", Some(first.id)))
        .await
        .expect(CASE);
    assert_eq!(
        (
            grandchild.key.as_str(),
            grandchild.number,
            grandchild.child_number,
            grandchild.refines_id,
        ),
        ("R-ENT-1.1.1", None, Some(1), Some(first.id)),
        "{CASE}: nesting goes to any depth"
    );
    let top = store
        .mint_requirement(ids::AREA_ENT, new_requirement("Top-level again."))
        .await
        .expect(CASE);
    assert_eq!(
        (top.key.as_str(), top.number),
        ("R-ENT-3", Some(3)),
        "{CASE}: nesting left the area counter alone"
    );

    refused_with(
        CASE,
        store
            .mint_requirement(
                ids::AREA_STO,
                refining("In the wrong area.", Some(ids::REQ_ENT_1)),
            )
            .await,
        &requirement_child_area("R-ENT-1", "ENT"),
        "a child of R-ENT-1 asked in STO",
    );
    let third = store
        .mint_requirement(
            ids::AREA_ENT,
            refining("After the refusal.", Some(ids::REQ_ENT_1)),
        )
        .await
        .expect(CASE);
    assert_eq!(
        third.key, "R-ENT-1.3",
        "{CASE}: the refused child burned no number"
    );
    let sto = store
        .mint_requirement(ids::AREA_STO, new_requirement("STO is untouched."))
        .await
        .expect(CASE);
    assert_eq!(sto.key, "R-STO-2", "{CASE}: nor did it move STO's counter");

    let (orch, workspace) = platform_orch(store, CASE).await;
    let scoped = store
        .mint_requirement(orch, refining("A workspace split.", Some(workspace.id)))
        .await
        .expect(CASE);
    assert_eq!(
        (scoped.key.as_str(), scoped.number, scoped.child_number),
        ("W-ORCH-1.1", None, Some(1)),
        "{CASE}: a scope row nests the same way"
    );
}

/// MOD-149 D4: a project requirement refining its workspace's is a top-level row of its own
/// project, keyed and numbered there, with `refines_id` pointing across.
pub(super) async fn requirement_cross_owner_refinement_keeps_its_own_key<S: WriteStore>(store: &S) {
    const CASE: &str = "requirement_cross_owner_refinement_keeps_its_own_key";

    let (_, workspace) = platform_orch(store, CASE).await;
    let htui = store
        .mint_requirement(ids::AREA_ENT, refining("htui's share.", Some(workspace.id)))
        .await
        .expect(CASE);
    assert_eq!(
        (
            htui.key.as_str(),
            htui.number,
            htui.child_number,
            htui.refines_id,
            htui.project_id,
            htui.area_id,
        ),
        (
            "R-ENT-3",
            Some(3),
            None,
            Some(workspace.id),
            ids::PROJECT_HTUI,
            ids::AREA_ENT
        ),
        "{CASE}: a cross-owner refinement keeps its project's key"
    );
    assert!(!htui.is_nested(), "{CASE}: and is not nested");
    assert_eq!(
        store.requirement(htui.id).await.expect(CASE),
        Some(htui.clone()),
        "{CASE}: it reads back as it was returned"
    );

    let cli = area_in(store, ids::PROJECT_AGY, "CLI", CASE).await;
    let agy = store
        .mint_requirement(cli, refining("agy's share.", Some(workspace.id)))
        .await
        .expect(CASE);
    assert_eq!(
        (
            agy.key.as_str(),
            agy.number,
            agy.child_number,
            agy.refines_id
        ),
        ("R-CLI-1", Some(1), None, Some(workspace.id)),
        "{CASE}: every member refines its workspace's requirement"
    );
}

/// MOD-149 D4: a refinement outside its reach, of an unknown requirement, or of a withdrawn one
/// is refused, and nothing is written: no row, no number.
pub(super) async fn requirement_refinement_outside_reach_is_refused<S: WriteStore>(store: &S) {
    const CASE: &str = "requirement_refinement_outside_reach_is_refused";

    let (orch, workspace) = platform_orch(store, CASE).await;
    let gfx = area_in(store, ids::PROJECT_VULKAN, "GFX", CASE).await;
    let cli = area_in(store, ids::PROJECT_AGY, "CLI", CASE).await;
    let art = area_in(store, ids::PROJECT_SCOPE_GRAPHICS, "ART", CASE).await;
    let agy = store
        .mint_requirement(cli, new_requirement("An agy requirement."))
        .await
        .expect(CASE);
    store
        .withdraw_requirement(
            ids::REQ_ENT_2,
            1,
            ids::HTUI_ANA_2,
            ids::USER,
            Some(ids::BOX),
        )
        .await
        .expect(CASE);

    let projects = [
        ids::PROJECT_HTUI,
        ids::PROJECT_AGY,
        ids::PROJECT_VULKAN,
        ids::PROJECT_SCOPE_PLATFORM,
        ids::PROJECT_SCOPE_GRAPHICS,
    ];
    let mut before = Vec::new();
    for project in projects {
        before.push(requirement_keys(store, project, CASE).await);
    }

    let outside = [
        (
            gfx,
            workspace.id,
            "W-ORCH-1",
            "vulkan-tutorials refining Platform's",
        ),
        (
            ids::AREA_ENT,
            agy.id,
            "R-CLI-1",
            "htui refining a sibling project's",
        ),
        (
            orch,
            ids::REQ_ENT_1,
            "R-ENT-1",
            "Platform refining a member's",
        ),
        (
            art,
            workspace.id,
            "W-ORCH-1",
            "Graphics refining Platform's",
        ),
    ];
    for (area, parent, key, what) in outside {
        refused_with(
            CASE,
            store
                .mint_requirement(area, refining("Out of reach.", Some(parent)))
                .await,
            &requirement_refines_outside_reach(key),
            what,
        );
    }
    not_found_on(
        CASE,
        store
            .mint_requirement(
                ids::AREA_ENT,
                refining("Of nothing.", Some(RequirementId::new())),
            )
            .await,
        "requirement",
        "an unknown parent",
    );
    refused_with(
        CASE,
        store
            .mint_requirement(
                ids::AREA_ENT,
                refining("Of a withdrawn one.", Some(ids::REQ_ENT_2)),
            )
            .await,
        &requirement_withdrawn("R-ENT-2"),
        "a withdrawn parent",
    );

    let mut after = Vec::new();
    for project in projects {
        after.push(requirement_keys(store, project, CASE).await);
    }
    assert_eq!(after, before, "{CASE}: no refusal wrote a row");

    let mut next = Vec::new();
    for (area, parent) in [
        (gfx, None),
        (ids::AREA_ENT, None),
        (cli, None),
        (orch, None),
        (art, None),
        (orch, Some(workspace.id)),
        (ids::AREA_ENT, Some(ids::REQ_ENT_1)),
    ] {
        next.push(
            store
                .mint_requirement(area, refining("Next.", parent))
                .await
                .expect(CASE)
                .key,
        );
    }
    assert_eq!(
        next,
        [
            "R-GFX-1",
            "R-ENT-3",
            "R-CLI-2",
            "W-ORCH-2",
            "W-ART-1",
            "W-ORCH-1.1",
            "R-ENT-1.1"
        ],
        "{CASE}: no refusal burned a number"
    );
}

/// MOD-149 D6, D7: `requirement_refinements` lists every refining row, nested and cross-owner,
/// in list order; `requirements` puts a child right after its parent.
pub(super) async fn requirement_refinements_list_every_owner<S: WriteStore>(store: &S) {
    const CASE: &str = "requirement_refinements_list_every_owner";

    let first = store
        .mint_requirement(ids::AREA_ENT, refining("Split one.", Some(ids::REQ_ENT_1)))
        .await
        .expect(CASE);
    let second = store
        .mint_requirement(ids::AREA_ENT, refining("Split two.", Some(ids::REQ_ENT_1)))
        .await
        .expect(CASE);
    let (orch, workspace) = platform_orch(store, CASE).await;
    let nested = store
        .mint_requirement(orch, refining("Nested.", Some(workspace.id)))
        .await
        .expect(CASE);
    let htui = store
        .mint_requirement(ids::AREA_ENT, refining("Across.", Some(workspace.id)))
        .await
        .expect(CASE);
    assert_eq!(
        (nested.key.as_str(), htui.key.as_str()),
        ("W-ORCH-1.1", "R-ENT-3"),
        "{CASE}: the setup"
    );

    assert_eq!(
        store
            .requirement_refinements(workspace.id)
            .await
            .expect(CASE),
        vec![htui.clone(), nested.clone()],
        "{CASE}: both owners' refinements, ENT before ORCH"
    );
    assert_eq!(
        store
            .requirement_refinements(ids::REQ_ENT_1)
            .await
            .expect(CASE),
        vec![first, second],
        "{CASE}: the nested children in order"
    );
    assert_eq!(
        store
            .requirement_refinements(RequirementId::new())
            .await
            .expect(CASE),
        Vec::new(),
        "{CASE}: an unknown id has none"
    );
    assert_eq!(
        requirement_keys(store, ids::PROJECT_HTUI, CASE).await,
        [
            "R-ENT-1",
            "R-ENT-1.1",
            "R-ENT-1.2",
            "R-ENT-2",
            "R-ENT-3",
            "R-STO-1"
        ],
        "{CASE}: a child follows its parent"
    );
}

/// MOD-149 D8: a refined requirement's coverage is its refinements', all or any; a leaf's is its
/// own `addresses` citations'. The split rule recurses (`W-ORCH-1 -> R-ENT-3 -> R-ENT-3.1`), a
/// withdrawn refinement is ignored, and a requirement whose every refinement is withdrawn falls
/// back to its own citations.
pub(super) async fn requirement_coverage_derives_from_splits<S: WriteStore>(store: &S) {
    const CASE: &str = "requirement_coverage_derives_from_splits";

    let (_, workspace) = platform_orch(store, CASE).await;
    let ent = store
        .mint_requirement(ids::AREA_ENT, refining("ENT's share.", Some(workspace.id)))
        .await
        .expect(CASE);
    let sto = store
        .mint_requirement(ids::AREA_STO, refining("STO's share.", Some(workspace.id)))
        .await
        .expect(CASE);
    assert_eq!(
        (ent.key.as_str(), sto.key.as_str()),
        ("R-ENT-3", "R-STO-2"),
        "{CASE}: the setup"
    );

    assert_eq!(
        requirement_coverage_state(store, workspace.id)
            .await
            .expect(CASE),
        CoverageState::Open,
        "{CASE}: no refinement is cited"
    );
    store
        .cite(ids::HTUI_FEAT_1, ent.id, CitationKind::Addresses, None)
        .await
        .expect(CASE);
    assert_eq!(
        requirement_coverage_state(store, workspace.id)
            .await
            .expect(CASE),
        CoverageState::InProgress,
        "{CASE}: an open item addresses one refinement"
    );
    for refinement in [ent.id, sto.id] {
        store
            .cite(ids::HTUI_FIX_1, refinement, CitationKind::Addresses, None)
            .await
            .expect(CASE);
    }
    assert_eq!(
        requirement_coverage_state(store, ent.id).await.expect(CASE),
        CoverageState::Covered,
        "{CASE}: a closed `done` item covers a leaf"
    );
    assert_eq!(
        requirement_coverage_state(store, workspace.id)
            .await
            .expect(CASE),
        CoverageState::Covered,
        "{CASE}: every refinement is covered"
    );
    assert_eq!(
        requirement_coverage_state(store, ids::REQ_STO_1)
            .await
            .expect(CASE),
        CoverageState::Covered,
        "{CASE}: the fixture leaf R-STO-1 (FEAT-1 open, FIX-1 done)"
    );

    // Recursion: R-ENT-3's own citations still read Covered, but once split it follows its
    // uncited child, and the root follows R-ENT-3's walk, not its citations.
    let grandchild = store
        .mint_requirement(ids::AREA_ENT, refining("ENT's share, split.", Some(ent.id)))
        .await
        .expect(CASE);
    assert_eq!(grandchild.key, "R-ENT-3.1", "{CASE}: the nested child");
    assert_eq!(
        requirement_coverage_state(store, ent.id).await.expect(CASE),
        CoverageState::Open,
        "{CASE}: a split R-ENT-3 follows its uncited child, not its own `done` citation"
    );
    assert_eq!(
        requirement_coverage_state(store, workspace.id)
            .await
            .expect(CASE),
        CoverageState::InProgress,
        "{CASE}: the root walks down to R-ENT-3.1 (R-ENT-3 by its citations would read Covered)"
    );

    // One refinement withdrawn: the root follows only the others.
    store
        .withdraw_requirement(
            sto.id,
            sto.version,
            ids::HTUI_ANA_2,
            ids::USER,
            Some(ids::BOX),
        )
        .await
        .expect(CASE);
    assert_eq!(
        requirement_coverage_state(store, workspace.id)
            .await
            .expect(CASE),
        CoverageState::Open,
        "{CASE}: the withdrawn R-STO-2 (still cited `done`) no longer counts; R-ENT-3 alone is Open"
    );

    // Every refinement withdrawn: R-ENT-3 falls back to its own citations.
    store
        .withdraw_requirement(
            grandchild.id,
            grandchild.version,
            ids::HTUI_ANA_2,
            ids::USER,
            Some(ids::BOX),
        )
        .await
        .expect(CASE);
    assert_eq!(
        requirement_coverage_state(store, ent.id).await.expect(CASE),
        CoverageState::Covered,
        "{CASE}: R-ENT-3's only refinement is withdrawn; its own `done` citation decides"
    );
    assert_eq!(
        requirement_coverage_state(store, workspace.id)
            .await
            .expect(CASE),
        CoverageState::Covered,
        "{CASE}: the root follows R-ENT-3 alone"
    );

    // The root's every refinement withdrawn: its own citations, an open item's, decide.
    store
        .cite(
            ids::HTUI_FEAT_1,
            workspace.id,
            CitationKind::Addresses,
            None,
        )
        .await
        .expect(CASE);
    store
        .withdraw_requirement(
            ent.id,
            ent.version,
            ids::HTUI_ANA_2,
            ids::USER,
            Some(ids::BOX),
        )
        .await
        .expect(CASE);
    assert_eq!(
        requirement_coverage_state(store, workspace.id)
            .await
            .expect(CASE),
        CoverageState::InProgress,
        "{CASE}: W-ORCH-1 has no live refinement; an open item addresses it"
    );
}

/// MOD-149 D9: a workspace delete takes its scope row's requirements; a member's refinement of
/// one survives as a plain top-level requirement (`ON DELETE SET NULL`), stamped.
pub(super) async fn workspace_delete_detaches_refining_requirements<S: WriteStore>(store: &S) {
    const CASE: &str = "workspace_delete_detaches_refining_requirements";

    let (_, workspace) = platform_orch(store, CASE).await;
    let htui = store
        .mint_requirement(ids::AREA_ENT, refining("htui's share.", Some(workspace.id)))
        .await
        .expect(CASE);
    store
        .delete_workspace(ids::WORKSPACE_PLATFORM)
        .await
        .expect(CASE);

    assert_eq!(
        store.requirement(workspace.id).await.expect(CASE),
        None,
        "{CASE}: the scope row's requirement went with it"
    );
    let survivor = store
        .requirement(htui.id)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the member's refinement survives"));
    assert!(
        survivor.updated_at > htui.updated_at,
        "{CASE}: the detach stamped the row ({} after {})",
        survivor.updated_at,
        htui.updated_at
    );
    assert_eq!(
        survivor,
        Requirement {
            refines_id: None,
            updated_at: survivor.updated_at,
            ..htui
        },
        "{CASE}: it keeps its key and number, and refines nothing"
    );
    assert_eq!(
        (survivor.key.as_str(), survivor.number),
        ("R-ENT-3", Some(3)),
        "{CASE}: R-ENT-3 stays R-ENT-3"
    );
}

// ---- MOD-118 M3: the batch mint, all or nothing (plan D1) ----------------------------------

/// The ids of a batch, in batch order.
pub(super) fn batch_ids(batch: &[(RequirementAreaId, NewRequirement)]) -> Vec<RequirementId> {
    batch.iter().map(|(_, new)| new.id).collect()
}

/// MOD-118 M3 D1: a split lands in one call: a new workspace head, then parts in two member
/// projects refining it by its client-minted id and one nested under it in its own scope row,
/// each keyed, numbered and revised exactly as a single mint would be.
pub(super) async fn requirement_batch_mints_a_split_in_one_go<S: WriteStore>(store: &S) {
    const CASE: &str = "requirement_batch_mints_a_split_in_one_go";

    let (orch, _) = platform_orch(store, CASE).await;
    let cli = area_in(store, ids::PROJECT_AGY, "CLI", CASE).await;
    let head = new_requirement("Every member runs the split.");
    let batch = vec![
        (orch, head.clone()),
        (ids::AREA_ENT, refining("htui's part.", Some(head.id))),
        (cli, refining("agy's part.", Some(head.id))),
        (orch, refining("The workspace's own part.", Some(head.id))),
    ];
    let asked = batch_ids(&batch);

    let rows = store.mint_requirements(batch).await.expect(CASE);
    assert_eq!(
        rows.iter().map(|row| row.id).collect::<Vec<_>>(),
        asked,
        "{CASE}: the rows answer in batch order, each with its client-minted id"
    );
    assert_eq!(
        rows.iter()
            .map(|row| (
                row.key.as_str(),
                row.number,
                row.child_number,
                row.refines_id,
                row.version,
                row.state,
            ))
            .collect::<Vec<_>>(),
        vec![
            ("W-ORCH-2", Some(2), None, None, 1, RequirementState::Active),
            (
                "R-ENT-3",
                Some(3),
                None,
                Some(head.id),
                1,
                RequirementState::Active
            ),
            (
                "R-CLI-1",
                Some(1),
                None,
                Some(head.id),
                1,
                RequirementState::Active
            ),
            (
                "W-ORCH-2.1",
                None,
                Some(1),
                Some(head.id),
                1,
                RequirementState::Active
            ),
        ],
        "{CASE}: each element keyed as a single mint would key it"
    );
    for row in &rows {
        assert_eq!(
            store.requirement(row.id).await.expect(CASE).as_ref(),
            Some(row),
            "{CASE}: {} reads back as it was returned",
            row.key
        );
        assert_eq!(
            store
                .requirement_revisions(row.id)
                .await
                .expect(CASE)
                .map(|revisions| revisions
                    .iter()
                    .map(|revision| (revision.version, revision.reason.clone()))
                    .collect::<Vec<_>>()),
            Some(vec![(1, "created".to_owned())]),
            "{CASE}: {} has its revision 1",
            row.key
        );
    }
    let mut refinements: Vec<String> = store
        .requirement_refinements(head.id)
        .await
        .expect(CASE)
        .into_iter()
        .map(|row| row.key)
        .collect();
    refinements.sort_unstable();
    assert_eq!(
        refinements,
        ["R-CLI-1", "R-ENT-3", "W-ORCH-2.1"],
        "{CASE}: the head lists every part of the split"
    );

    let next = store
        .mint_requirement(orch, new_requirement("After the batch."))
        .await
        .expect(CASE);
    assert_eq!(
        next.key, "W-ORCH-3",
        "{CASE}: the batch left the area counter at its last number"
    );
}

/// MOD-118 M3 D1: the first refusal of a batch aborts all of it, whatever element it falls on:
/// no row and no revision of the batch reads back, no project's keys moved, and the next single
/// mints take the numbers they would have taken before the batch.
pub(super) async fn requirement_batch_is_all_or_nothing<S: WriteStore>(store: &S) {
    const CASE: &str = "requirement_batch_is_all_or_nothing";

    let (orch, workspace) = platform_orch(store, CASE).await;
    let cli = area_in(store, ids::PROJECT_AGY, "CLI", CASE).await;
    let gfx = area_in(store, ids::PROJECT_VULKAN, "GFX", CASE).await;
    store
        .withdraw_requirement(
            ids::REQ_ENT_2,
            1,
            ids::HTUI_ANA_2,
            ids::USER,
            Some(ids::BOX),
        )
        .await
        .expect(CASE);

    let projects = [
        ids::PROJECT_HTUI,
        ids::PROJECT_AGY,
        ids::PROJECT_VULKAN,
        ids::PROJECT_SCOPE_PLATFORM,
    ];
    let mut before = Vec::new();
    for project in projects {
        before.push(requirement_keys(store, project, CASE).await);
    }

    /// What a refused batch answers.
    enum BatchRefusal {
        Sentence(String),
        UnknownArea,
        AnyConstraint,
    }
    // A head and parts that move every kind of counter (the head's area, a member's area, a
    // fresh area, the head's own child counter and an existing parent's), then the last element
    // `last` builds from the head's id.
    let batch_with = |last: &dyn Fn(RequirementId) -> (RequirementAreaId, NewRequirement)| {
        let head = new_requirement("A head that never lands.");
        let head_id = head.id;
        vec![
            (orch, head),
            (ids::AREA_ENT, refining("htui's part.", Some(head_id))),
            (cli, refining("agy's part.", Some(head_id))),
            (orch, refining("Nested under the head.", Some(head_id))),
            (orch, refining("Nested under W-ORCH-1.", Some(workspace.id))),
            last(head_id),
        ]
    };

    let cases = [
        (
            "a last element out of reach",
            batch_with(&|head| (gfx, refining("Out of reach.", Some(head)))),
            BatchRefusal::Sentence(requirement_refines_outside_reach("W-ORCH-2")),
        ),
        (
            "a last element in an unknown area",
            batch_with(&|_| (RequirementAreaId::new(), new_requirement("Nowhere."))),
            BatchRefusal::UnknownArea,
        ),
        (
            "a last element with an existing id",
            batch_with(&|_| {
                (
                    ids::AREA_ENT,
                    NewRequirement {
                        id: ids::REQ_ENT_1,
                        ..new_requirement("A duplicate.")
                    },
                )
            }),
            BatchRefusal::AnyConstraint,
        ),
        (
            "a last element refining a withdrawn requirement",
            batch_with(&|_| {
                (
                    ids::AREA_ENT,
                    refining("Of a withdrawn one.", Some(ids::REQ_ENT_2)),
                )
            }),
            BatchRefusal::Sentence(requirement_withdrawn("R-ENT-2")),
        ),
    ];
    for (what, batch, refusal) in cases {
        let fresh: Vec<RequirementId> = batch_ids(&batch)
            .into_iter()
            .filter(|id| *id != ids::REQ_ENT_1)
            .collect();

        let outcome = store.mint_requirements(batch).await;
        match refusal {
            BatchRefusal::Sentence(sentence) => refused_with(CASE, outcome, &sentence, what),
            BatchRefusal::UnknownArea => not_found_on(CASE, outcome, "requirement_area", what),
            BatchRefusal::AnyConstraint => assert!(
                matches!(outcome, Err(StoreError::Constraint(_))),
                "{CASE}: {what} is Constraint, got {outcome:?}"
            ),
        }

        for id in fresh {
            assert_eq!(
                store.requirement(id).await.expect(CASE),
                None,
                "{CASE}: {what}: no row of the batch reads back"
            );
            assert_eq!(
                store.requirement_revisions(id).await.expect(CASE),
                Some(Vec::new()),
                "{CASE}: {what}: nor any revision"
            );
        }
        let mut after = Vec::new();
        for project in projects {
            after.push(requirement_keys(store, project, CASE).await);
        }
        assert_eq!(after, before, "{CASE}: {what}: no project's keys moved");
    }

    let mut next = Vec::new();
    for (area, parent) in [
        (orch, None),
        (ids::AREA_ENT, None),
        (cli, None),
        (orch, Some(workspace.id)),
    ] {
        next.push(
            store
                .mint_requirement(area, refining("Next.", parent))
                .await
                .expect(CASE)
                .key,
        );
    }
    assert_eq!(
        next,
        ["W-ORCH-2", "R-ENT-3", "R-CLI-1", "W-ORCH-1.1"],
        "{CASE}: no refused batch moved a counter"
    );
}

/// MOD-118 M3 D1: a batch with no new head splits an existing workspace requirement across its
/// members (M4's "split under an existing `W-`"); an empty batch is refused.
pub(super) async fn requirement_batch_splits_an_existing_workspace_requirement<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "requirement_batch_splits_an_existing_workspace_requirement";

    let (_, workspace) = platform_orch(store, CASE).await;
    let cli = area_in(store, ids::PROJECT_AGY, "CLI", CASE).await;

    let rows = store
        .mint_requirements(vec![
            (ids::AREA_ENT, refining("htui's share.", Some(workspace.id))),
            (cli, refining("agy's share.", Some(workspace.id))),
        ])
        .await
        .expect(CASE);
    assert_eq!(
        rows.iter()
            .map(|row| (row.key.as_str(), row.refines_id, row.version))
            .collect::<Vec<_>>(),
        vec![
            ("R-ENT-3", Some(workspace.id), 1),
            ("R-CLI-1", Some(workspace.id), 1),
        ],
        "{CASE}: each member's part keeps its own key and refines W-ORCH-1"
    );
    let mut refinements: Vec<String> = store
        .requirement_refinements(workspace.id)
        .await
        .expect(CASE)
        .into_iter()
        .map(|row| row.key)
        .collect();
    refinements.sort_unstable();
    assert_eq!(
        refinements,
        ["R-CLI-1", "R-ENT-3"],
        "{CASE}: W-ORCH-1 lists both parts"
    );

    let keys = requirement_keys(store, ids::PROJECT_HTUI, CASE).await;
    refused_with(
        CASE,
        store.mint_requirements(Vec::new()).await,
        &requirement_batch_empty(),
        "an empty batch",
    );
    assert_eq!(
        requirement_keys(store, ids::PROJECT_HTUI, CASE).await,
        keys,
        "{CASE}: an empty batch wrote nothing"
    );
}
