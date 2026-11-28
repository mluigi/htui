//! The `reveal` topic of `tests`.
#![cfg(test)]

use super::*;

/// D11: the tree's motion is the tree's with the detail focused; with the list focused it
/// is the tab's; the detail's scroll acts anywhere.
#[tokio::test]
async fn motion_follows_the_focused_pane() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    assert_eq!(
        bench.key_at(&mut view, PaneId::List, KeyCode::Char('j')),
        Handled::Pass
    );
    assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_ENT_1)));
    assert_eq!(
        bench.key_at(&mut view, PaneId::List, KeyCode::Enter),
        Handled::Pass,
        "the list's fold"
    );
    assert_eq!(
        bench.key_at(&mut view, PaneId::Detail, KeyCode::Char('j')),
        Handled::Consumed
    );
    assert_ne!(view.selected, Some(Row::Requirement(ids::REQ_ENT_1)));
    view.pane_rows.set(10);
    assert_eq!(
        bench.key_at(&mut view, PaneId::List, KeyCode::Char('J')),
        Handled::Consumed
    );
    assert_eq!(view.scroll.offset(), 1);
    assert_eq!(
        bench.key_at(&mut view, PaneId::List, KeyCode::Char('/')),
        Handled::Consumed
    );
    assert!(
        matches!(view.mode, Mode::Filter { .. }),
        "the filter opened"
    );
}

/// MOD-118 M3 D10: `n` opens the modal in the tree and in the graph alike, its scope the
/// cursor's entry and its parent the cursor's requirement, [`subject`](RequirementsView::subject)
/// of the row: in the tree a link row's anchor (`↑ from` and `⇢`), in the graph an own card's
/// requirement (a requirement card, an item card's covered one).
#[tokio::test]
async fn n_opens_the_modal_in_the_tree_and_in_the_graph() {
    let (snapshot, bench) = bench().await;
    let from = Row::From {
        child: ids::REQ_DRV_1,
        parent: ids::REQ_PLT_1,
    };
    let split = Row::Split {
        parent: ids::REQ_PLT_1,
        child: ids::REQ_DRV_1,
    };
    let scope_row = snapshot
        .workspace
        .as_ref()
        .expect("Platform's scope row")
        .project_id;
    let cases = [
        // The tree: a requirement, then the link rows' anchors.
        (
            View::Tree,
            Owner::Project(ids::PROJECT_AGY),
            Row::Requirement(ids::REQ_DRV_1),
            ids::PROJECT_AGY,
            ids::AREA_DRV,
            ids::REQ_DRV_1,
        ),
        (
            View::Tree,
            Owner::Project(ids::PROJECT_AGY),
            from,
            ids::PROJECT_AGY,
            ids::AREA_DRV,
            ids::REQ_DRV_1,
        ),
        (
            View::Tree,
            Owner::Workspace,
            split,
            scope_row,
            ids::AREA_PLT,
            ids::REQ_PLT_1,
        ),
        // The graph: an own requirement card, and an item card's covered requirement.
        (
            View::Graph,
            Owner::Project(ids::PROJECT_AGY),
            Row::Requirement(ids::REQ_DRV_1),
            ids::PROJECT_AGY,
            ids::AREA_DRV,
            ids::REQ_DRV_1,
        ),
        (
            View::Graph,
            Owner::Project(ids::PROJECT_AGY),
            FIX_1_ROW,
            ids::PROJECT_AGY,
            ids::AREA_DRV,
            ids::REQ_DRV_1_1,
        ),
    ];
    for (shown, owner, row, project, area, parent) in cases {
        let mut view = bench.view(snapshot.clone());
        view.owner = Some(owner);
        view.selected = Some(row);
        view.view = shown;
        let batch = create(&bench, &mut view, "A third way.");
        assert!(
            matches!(
                batch.as_slice(),
                [RequirementDraft { project: p, area: a, refines: Refines::Existing(r), .. }]
                    if *p == project && *a == area && *r == parent
            ),
            "{shown:?} {row:?}: {batch:?}"
        );
    }

    // On an area row: top-level in it.
    let mut view = bench.view(snapshot);
    view.owner = Some(Owner::Project(ids::PROJECT_AGY));
    view.selected = Some(Row::Area(ids::AREA_DRV));
    let batch = create(&bench, &mut view, "Top.");
    assert!(
        matches!(
            batch.as_slice(),
            [RequirementDraft { area, refines: Refines::None, .. }] if *area == ids::AREA_DRV
        ),
        "{batch:?}"
    );
}

/// D9: `Enter` on each link row emits its reveal: the item for `↳`, the other requirement
/// for `⇢` and `↑`.
#[tokio::test]
async fn enter_on_each_link_row_emits_its_reveal() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    let cases = [
        (
            Owner::Project(ids::PROJECT_AGY),
            Row::Covering {
                requirement: ids::REQ_DRV_1_1,
                item: ids::AGY_FIX_1,
                kind: htui_core::model::CitationKind::Addresses,
            },
            RevealTarget::Item {
                id: ids::AGY_FIX_1,
                key: "FIX-1".to_owned(),
            },
        ),
        (
            Owner::Workspace,
            Row::Split {
                parent: ids::REQ_PLT_1,
                child: ids::REQ_DRV_1,
            },
            RevealTarget::Requirement {
                id: ids::REQ_DRV_1,
                key: "R-DRV-1".to_owned(),
            },
        ),
        (
            Owner::Project(ids::PROJECT_AGY),
            Row::From {
                child: ids::REQ_DRV_1,
                parent: ids::REQ_PLT_1,
            },
            RevealTarget::Requirement {
                id: ids::REQ_PLT_1,
                key: "W-PLT-1".to_owned(),
            },
        ),
    ];
    for (owner, row, target) in cases {
        view.owner = Some(owner);
        view.selected = Some(row);
        assert_eq!(
            bench.key(&mut view, KeyCode::Enter),
            Handled::Consumed,
            "{row:?}"
        );
        let actions = bench.emit.take();
        assert!(
            actions
                .iter()
                .any(|action| matches!(action, Action::Reveal(got) if *got == target)),
            "{row:?}: {actions:?}"
        );
    }
    // A leaf requirement declines: the stack's fold follows, taken by the tree.
    view.owner = Some(Owner::Project(ids::PROJECT_AGY));
    view.selected = Some(Row::Requirement(ids::REQ_DRV_1_2));
    assert_eq!(view.open(&bench.ctx()), Handled::Pass);
}

/// D9: `Enter` on a requirement with children folds it, and again unfolds it.
#[tokio::test]
async fn enter_on_a_requirement_with_children_folds_it() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    view.owner = Some(Owner::Project(ids::PROJECT_AGY));
    view.selected = Some(Row::Requirement(ids::REQ_DRV_1));
    bench.key(&mut view, KeyCode::Enter);
    assert_eq!(
        view.rows(),
        [Row::Area(ids::AREA_DRV), Row::Requirement(ids::REQ_DRV_1)]
    );
    bench.key(&mut view, KeyCode::Enter);
    assert!(view.fold.is_empty());
    assert!(bench.emit.take().is_empty(), "a fold sends nothing");
}

/// R1 F6 (maintainer, 2026-11-19): `Enter` on an `↑` parent of another workspace emits its
/// reveal, as on any `↑` row, with no notice: the tab lands on it in its owner's workspace
/// (`workspaces_requirements::enter_on_an_outside_parent_lands_on_it_in_its_workspace`).
#[tokio::test]
async fn enter_on_an_outside_parent_emits_its_reveal() {
    let (mut snapshot, bench) = bench().await;
    // W-PLT-1 as another workspace's: no entry holds it, `outside` does.
    let scope_row = snapshot.workspace.take().expect("Platform's scope row");
    let parent = scope_row
        .requirements
        .iter()
        .find(|row| row.id == ids::REQ_PLT_1)
        .expect("W-PLT-1")
        .clone();
    snapshot.outside.push(parent);
    snapshot.outside_owners.insert(
        ids::REQ_PLT_1,
        (ids::WORKSPACE_GRAPHICS, "Graphics".to_owned()),
    );
    let mut view = bench.view(snapshot);
    view.owner = Some(Owner::Project(ids::PROJECT_AGY));
    view.selected = Some(Row::From {
        child: ids::REQ_DRV_1,
        parent: ids::REQ_PLT_1,
    });
    assert_eq!(view.held_owner(ids::REQ_PLT_1), None);
    assert_eq!(
        view.outside_workspace(ids::REQ_PLT_1),
        Some(ids::WORKSPACE_GRAPHICS)
    );
    assert_eq!(bench.key(&mut view, KeyCode::Enter), Handled::Consumed);
    let actions = bench.emit.take();
    assert!(
        matches!(
            actions.as_slice(),
            [Action::Reveal(RevealTarget::Requirement { id, key })]
                if *id == ids::REQ_PLT_1 && key == "W-PLT-1"
        ),
        "{actions:?}"
    );
    assert_eq!(view.notice, None);
}

/// D10: the row cursor restores onto a view moved since, its requirement's detail read; a
/// link row too; an open form keeps its text.
#[tokio::test]
async fn the_row_cursor_restores_and_a_form_keeps_its_text() {
    let (snapshot, bench) = bench().await;
    let here = bench.view(snapshot.clone()).row_cursor().expect("a row");
    let mut moved = bench.view(snapshot.clone());
    bench.key(&mut moved, KeyCode::Char('j'));
    let _ = bench.emit.take();
    assert!(moved.restore_row(&here, &bench.ctx()));
    assert_eq!(moved.selected, Some(Row::Requirement(ids::REQ_ENT_1)));
    assert!(
        requests(&bench.emit.take()).iter().any(
            |request| matches!(request, StoreRequest::RequirementDetail(id) if *id == ids::REQ_ENT_1)
        ),
        "its detail is read"
    );

    let mut split = bench.view(snapshot.clone());
    split.owner = Some(Owner::Workspace);
    let row = Row::Split {
        parent: ids::REQ_PLT_1,
        child: ids::REQ_DRV_1,
    };
    split.fold.toggle_requirement(ids::REQ_PLT_1);
    assert!(split.restore_row(&row.cursor(None), &bench.ctx()));
    assert_eq!(split.selected, Some(row), "unfolded to show it");

    let mut form = bench.view(snapshot);
    bench.key(&mut form, KeyCode::Char('a'));
    assert!(!form.restore_row(&here, &bench.ctx()));
    assert!(matches!(form.mode, Mode::NewArea(_)));
}

/// D13: a reveal of a held requirement lands in its owner's tree; of one not held, asks;
/// over an open form, refuses and keeps the form.
#[tokio::test]
async fn a_reveal_lands_asks_or_refuses() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot.clone());
    assert_eq!(
        view.reveal(ids::REQ_DRV_1_2, "R-DRV-1.2", &bench.ctx()),
        Revealed::Landed(Owner::Project(ids::PROJECT_AGY))
    );
    assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_DRV_1_2)));
    let _ = bench.emit.take();

    let unknown = RequirementId::new();
    assert_eq!(
        view.reveal(unknown, "R-NOPE-1", &bench.ctx()),
        Revealed::Asked
    );
    assert!(
        matches!(
            requests(&bench.emit.take()).as_slice(),
            [StoreRequest::Requirements(read)] if *read == bench.scope
        ),
        "a read decides it"
    );
    bench.reply(&mut view, &StoreReply::Requirements(Box::new(snapshot)));
    assert_eq!(
        view.notice,
        Some(Notice::Error(super::super::not_in_these_requirements(
            "R-NOPE-1"
        )))
    );

    bench.key(&mut view, KeyCode::Char('e'));
    assert_eq!(
        view.reveal(ids::REQ_STO_1, "R-STO-1", &bench.ctx()),
        Revealed::Refused
    );
    assert!(matches!(view.mode, Mode::Requirement(_)), "the form stays");
}

/// R1 F9: a reveal into a workspace whose read is still out (no snapshot, no refusal) waits
/// for that read and sends no second one; after a refused read it reads again.
#[tokio::test]
async fn a_reveal_into_an_unread_workspace_reads_once() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    view.snapshot = None;
    assert_eq!(
        view.reveal(ids::REQ_DRV_1, "R-DRV-1", &bench.ctx()),
        Revealed::Asked
    );
    assert!(bench.emit.take().is_empty(), "the read out decides it");
    view.unavailable = Some("gone".to_owned());
    assert_eq!(
        view.reveal(ids::REQ_DRV_1, "R-DRV-1", &bench.ctx()),
        Revealed::Asked
    );
    assert!(
        matches!(
            requests(&bench.emit.take()).as_slice(),
            [StoreRequest::Requirements(_)]
        ),
        "a refused read is read again"
    );
}

/// MOD-59 re-review L2 (the Requirements tab's, ported): a batch refused before its insert is
/// a plain refusal on the modal's review: the message as the store gave it, the review kept,
/// no re-read. R1 F5: so are a nested head's three refusals (MOD-149 D4), named by the parent
/// it nests under.
#[tokio::test]
async fn a_mint_refused_before_its_insert_is_a_plain_refusal() {
    use htui_core::store::{requirement_child_area, requirement_refines_outside_reach};
    let (snapshot, bench) = bench().await;
    let top = [
        StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()),
        StoreError::Constraint(not_the_maintainer("htui")),
        StoreError::Constraint(requirements::BLANK_BODY.to_owned()),
        StoreError::NotFound {
            entity: "requirement_area",
            id: ids::AREA_ENT.to_string(),
        },
    ]
    .map(|refusal| (None, refusal));
    let nested = [
        requirement_refines_outside_reach("R-DRV-1"),
        requirement_child_area("R-DRV-1", "DRV"),
        requirement_withdrawn("R-DRV-1"),
    ]
    .map(|refusal| (Some(ids::REQ_DRV_1), StoreError::Constraint(refusal)));
    for (parent, refusal) in top.into_iter().chain(nested) {
        let message = refusal.to_string();
        let mut view = bench.view(snapshot.clone());
        if let Some(parent) = parent {
            view.owner = Some(Owner::Project(ids::PROJECT_AGY));
            view.selected = Some(Row::Requirement(parent));
        } else {
            view.selected = Some(Row::Area(ids::AREA_ENT));
        }
        let name = mint(&bench, &mut view, "Never written.");
        bench.reply(
            &mut view,
            &StoreReply::Failed {
                request: name,
                message: message.clone(),
            },
        );
        assert!(
            view.compose.as_ref().is_some_and(|compose| !compose.busy()),
            "{message}"
        );
        assert_eq!(modal_said(&view), Some(message.as_str()));
        assert_eq!(draft(&view), Some("Never written."), "{message}");
        let sent = bench.emit.take();
        assert!(requests(&sent).is_empty(), "{message}: {sent:?}");
    }
}

/// R1 F5, MOD-118 M3 D10: nothing nests under a withdrawn requirement: `n` on one opens the
/// modal with no parent preset (a withdrawn row is never an allowed parent).
#[tokio::test]
async fn n_on_a_withdrawn_requirement_nests_nothing_under_it() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(with_ent_1(snapshot, 2, RequirementState::Withdrawn));
    let batch = create(&bench, &mut view, "Beside it.");
    assert!(
        matches!(
            batch.as_slice(),
            [RequirementDraft { refines: Refines::None, area, .. }] if *area == ids::AREA_ENT
        ),
        "{batch:?}"
    );
}
