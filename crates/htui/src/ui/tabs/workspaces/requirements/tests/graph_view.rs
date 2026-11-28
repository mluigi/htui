//! The `graph_view` topic of `tests`.
#![cfg(test)]

use super::*;

/// D5: `v` turns to the graph and back without moving the cursor, a `↳` row included (not
/// moved onto its item's first citation), with either pane focused.
#[tokio::test]
async fn v_toggles_and_keeps_the_cursor_both_ways() {
    let (snapshot, bench) = bench().await;
    let mut view = agy_view(&bench, snapshot, FIX_1_ROW);
    assert_eq!(bench.key(&mut view, KeyCode::Char('v')), Handled::Consumed);
    assert_eq!(view.view, View::Graph);
    assert_eq!(view.selected, Some(FIX_1_ROW));
    assert_eq!(
        bench.key_at(&mut view, PaneId::List, KeyCode::Char('v')),
        Handled::Consumed,
        "taken with the list focused too"
    );
    assert_eq!(view.view, View::Tree);
    assert_eq!(view.selected, Some(FIX_1_ROW));
    assert!(
        bench.emit.take().is_empty(),
        "the same anchor: nothing read"
    );
}

/// D5: an area cursor is put on its first requirement's node on the way into the graph, so
/// the write keys act on what is highlighted; its detail is read.
#[tokio::test]
async fn an_area_cursor_lands_on_its_first_requirement_in_the_graph() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot.clone());
    view.selected = Some(Row::Area(ids::AREA_STO));
    bench.key(&mut view, KeyCode::Char('v'));
    assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_STO_1)));
    assert_eq!(details(&bench.emit.take()), [ids::REQ_STO_1]);

    let mut view = agy_view(&bench, snapshot, Row::Area(ids::AREA_DRV));
    bench.key(&mut view, KeyCode::Char('v'));
    assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_DRV_1)));
}

/// D6: `j`/`k`/`g`/`G` walk the nodes in the tree's order, clamped; each lands on the node's
/// first row, and only a new card requirement asks for its detail. With the list focused
/// they pass.
#[tokio::test]
async fn j_and_k_walk_the_nodes_in_tree_order() {
    use super::super::graph::GraphNode;
    let (snapshot, bench) = bench().await;
    let mut view = agy_view(&bench, snapshot, Row::Requirement(ids::REQ_DRV_1));
    bench.key(&mut view, KeyCode::Char('v'));
    let _ = bench.emit.take();
    let node = |view: &RequirementsView| view.selected.and_then(GraphNode::of);
    let walk = [
        // R1 F2: the `W-PLT-1` card's detail is its own.
        (GraphNode::Requirement(ids::REQ_PLT_1), Some(ids::REQ_PLT_1)),
        (
            GraphNode::Requirement(ids::REQ_DRV_1_1),
            Some(ids::REQ_DRV_1_1),
        ),
        (GraphNode::Item(ids::AGY_FIX_1), None),
        (
            GraphNode::Requirement(ids::REQ_DRV_1_2),
            Some(ids::REQ_DRV_1_2),
        ),
        (GraphNode::Requirement(ids::REQ_DRV_1_2), None),
    ];
    for (expected, read) in walk {
        assert_eq!(bench.key(&mut view, KeyCode::Char('j')), Handled::Consumed);
        assert_eq!(node(&view), Some(expected));
        assert_eq!(
            details(&bench.emit.take()),
            read.into_iter().collect::<Vec<_>>()
        );
    }
    assert_eq!(
        view.selected,
        Some(Row::Requirement(ids::REQ_DRV_1_2)),
        "the node's first row"
    );
    bench.key(&mut view, KeyCode::Char('k'));
    assert_eq!(node(&view), Some(GraphNode::Item(ids::AGY_FIX_1)));
    assert_eq!(view.selected, Some(FIX_1_ROW));
    bench.key(&mut view, KeyCode::Char('g'));
    assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_DRV_1)));
    bench.key(&mut view, KeyCode::Char('G'));
    assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_DRV_1_2)));
    assert_eq!(
        bench.key_at(&mut view, PaneId::List, KeyCode::Char('k')),
        Handled::Pass,
        "the list's"
    );
    assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_DRV_1_2)));
}

/// D7: `Enter` on a node does what its row does in the tree: an item reveals it, another
/// owner's requirement and an outside parent reveal the requirement; on the owner's own
/// requirement it is taken and nothing folds.
#[tokio::test]
async fn enter_on_a_graph_node_goes_where_its_row_does() {
    let (snapshot, bench) = bench().await;
    let from = Row::From {
        child: ids::REQ_DRV_1,
        parent: ids::REQ_PLT_1,
    };
    let cases = [
        (
            FIX_1_ROW,
            RevealTarget::Item {
                id: ids::AGY_FIX_1,
                key: "FIX-1".to_owned(),
            },
        ),
        (
            from,
            RevealTarget::Requirement {
                id: ids::REQ_PLT_1,
                key: "W-PLT-1".to_owned(),
            },
        ),
    ];
    for (row, target) in cases {
        let mut view = agy_view(&bench, snapshot.clone(), row);
        bench.key(&mut view, KeyCode::Char('v'));
        assert_eq!(view.selected, Some(row));
        // R1 F2: the `W-PLT-1` card's detail is read on the way in.
        let _ = bench.emit.take();
        assert_eq!(bench.key(&mut view, KeyCode::Enter), Handled::Consumed);
        let actions = bench.emit.take();
        assert!(
            matches!(actions.as_slice(), [Action::Reveal(got)] if *got == target),
            "{row:?}: {actions:?}"
        );
    }

    // R1 F6: W-PLT-1 as another workspace's parent, revealed all the same.
    let mut view = agy_view(&bench, with_outside_plt_1(snapshot.clone()), from);
    bench.key(&mut view, KeyCode::Char('v'));
    let _ = bench.emit.take();
    assert_eq!(bench.key(&mut view, KeyCode::Enter), Handled::Consumed);
    let actions = bench.emit.take();
    assert!(
        matches!(
            actions.as_slice(),
            [Action::Reveal(RevealTarget::Requirement { id, .. })] if *id == ids::REQ_PLT_1
        ),
        "{actions:?}"
    );

    // OQ2: the owner's own requirement (with children, so the tree would fold it).
    let mut view = agy_view(&bench, snapshot, Row::Requirement(ids::REQ_DRV_1));
    bench.key(&mut view, KeyCode::Char('v'));
    let _ = bench.emit.take();
    assert_eq!(bench.key(&mut view, KeyCode::Enter), Handled::Consumed);
    assert!(view.fold.is_empty(), "nothing folds from the graph");
    assert!(bench.emit.take().is_empty());
}

/// D5: a node the tree's folds hide is walked onto in the graph; back in the tree its row is
/// unfolded into view.
#[tokio::test]
async fn a_node_hidden_by_a_fold_is_unfolded_back_in_the_tree() {
    let (snapshot, bench) = bench().await;
    let mut view = agy_view(&bench, snapshot, Row::Requirement(ids::REQ_DRV_1));
    view.fold.toggle_requirement(ids::REQ_DRV_1);
    assert!(!view.rows().contains(&FIX_1_ROW), "folded away");
    bench.key(&mut view, KeyCode::Char('v'));
    for _ in 0..3 {
        bench.key(&mut view, KeyCode::Char('j'));
    }
    assert_eq!(view.selected, Some(FIX_1_ROW));
    bench.key(&mut view, KeyCode::Char('v'));
    assert_eq!(view.view, View::Tree);
    assert_eq!(view.selected, Some(FIX_1_ROW));
    assert!(
        view.rows().contains(&FIX_1_ROW),
        "unfolded: {:?}",
        view.rows()
    );
}

/// D9: the view is kept across another owner and another workspace.
#[tokio::test]
async fn the_view_survives_another_workspace() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    bench.key(&mut view, KeyCode::Char('v'));
    assert_eq!(view.view, View::Graph);
    assert!(!view.show(
        &bench.summary,
        Owner::Project(ids::PROJECT_AGY),
        &bench.ctx()
    ));
    assert_eq!(view.view, View::Graph, "another owner");
    let mut graphics = bench.summary.clone();
    graphics.workspace_id = ids::WORKSPACE_GRAPHICS;
    graphics.slug = "graphics".to_owned();
    assert!(view.show(&graphics, Owner::Workspace, &bench.ctx()));
    assert!(view.snapshot.is_none(), "another workspace is read afresh");
    assert_eq!(view.view, View::Graph, "another workspace");
}

/// D9: the row part names the graph (`graph|<row>`, `graph` with no row) and a restore takes
/// the view back with the row; a tree cursor puts the tree back.
#[tokio::test]
async fn the_row_cursor_names_the_view_and_restores_it() {
    let (snapshot, bench) = bench().await;
    let mut graph = agy_view(&bench, snapshot.clone(), FIX_1_ROW);
    bench.key(&mut graph, KeyCode::Char('v'));
    let here = graph.row_cursor().expect("a row");
    assert_eq!(here, format!("graph|{}", FIX_1_ROW.cursor(None)));

    let mut fresh = agy_view(&bench, snapshot.clone(), Row::Requirement(ids::REQ_DRV_1));
    assert!(fresh.restore_row(&here, &bench.ctx()));
    assert_eq!(fresh.view, View::Graph);
    assert_eq!(fresh.selected, Some(FIX_1_ROW));

    let tree = Row::Requirement(ids::REQ_DRV_1_2).cursor(Some(&snapshot));
    assert!(fresh.restore_row(&tree, &bench.ctx()));
    assert_eq!(fresh.view, View::Tree, "a tree cursor puts the tree back");
    assert_eq!(fresh.selected, Some(Row::Requirement(ids::REQ_DRV_1_2)));

    let mut bare = bench.view(snapshot.clone());
    assert!(bare.restore_row("graph", &bench.ctx()));
    assert_eq!(bare.view, View::Graph);
    assert_eq!(
        bare.selected,
        Some(Row::Requirement(ids::REQ_ENT_1)),
        "the cursor stays"
    );
    bare.selected = None;
    assert_eq!(bare.row_cursor().as_deref(), Some("graph"));

    // Before the read the view is set and the row waits for it.
    let mut unread = bench.view(snapshot.clone());
    unread.snapshot = None;
    assert!(unread.restore_row(&here, &bench.ctx()));
    assert_eq!(unread.view, View::Graph);
    unread.owner = Some(Owner::Project(ids::PROJECT_AGY));
    bench.reply(
        &mut unread,
        &StoreReply::Requirements(Box::new(snapshot.clone())),
    );
    assert_eq!(unread.view, View::Graph);
    assert_eq!(unread.selected, Some(FIX_1_ROW));

    let mut view = bench.view(snapshot);
    for nothing in ["graph|nothing", "graphs", "graph|"] {
        assert!(!view.restore_row(nothing, &bench.ctx()), "{nothing:?}");
        assert_eq!(view.view, View::Tree, "{nothing:?} moves nothing");
    }
}

/// D8: the hint row leads with the other view's word, before the writes.
#[tokio::test]
async fn the_hint_names_the_other_view() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    let line = |view: &RequirementsView| {
        view.keys_line(Keys::compiled(), &Theme::default())
            .expect("bound")
            .to_string()
    };
    assert!(
        line(&view).starts_with("v graph \u{b7} a area"),
        "{}",
        line(&view)
    );
    bench.key(&mut view, KeyCode::Char('v'));
    assert!(
        line(&view).starts_with("v tree \u{b7} a area"),
        "{}",
        line(&view)
    );
}

/// `v` in the filter is a letter of the filter, not the toggle.
#[tokio::test]
async fn v_in_the_filter_is_typed() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    bench.key(&mut view, KeyCode::Char('/'));
    bench.key(&mut view, KeyCode::Char('v'));
    assert_eq!(view.filter, "v");
    assert_eq!(view.view, View::Tree);
}

/// D10: an owner with areas but no requirement draws no graph and says how to see the tree.
#[tokio::test]
async fn a_graph_with_nothing_to_draw_names_the_tree_key() {
    let (snapshot, bench) = bench().await;
    let mut bare = snapshot;
    for entry in &mut bare.projects {
        entry.requirements.clear();
    }
    let mut view = bench.view(bare);
    view.selected = None;
    bench.key(&mut view, KeyCode::Char('v'));
    let text = drawn(&view, &bench, 60, 20);
    assert!(text.contains(super::super::NOTHING_TO_DRAW), "{text}");
    assert!(text.contains("`v` shows the tree"), "{text}");
}
