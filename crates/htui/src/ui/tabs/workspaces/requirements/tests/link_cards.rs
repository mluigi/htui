//! The `link_cards` topic of `tests`.
#![cfg(test)]

use super::*;

/// The demo's detail of `id`, as the worker answers it.
async fn detail_reply(id: RequirementId) -> StoreReply {
    StoreReply::RequirementDetail(Box::new(
        requirements::detail(&Backend::memory(MemStore::demo()), id)
            .await
            .expect("a demo requirement"),
    ))
}

/// R1 F2 (D5): in the graph a link card's detail is the card's own requirement, either
/// direction: agy's `W-PLT-1` card (its `↑ from` row) reads `W-PLT-1`, the workspace's
/// `R-DRV-1` card (its `⇢` row) reads `R-DRV-1`; `v` turns the detail with the card.
#[tokio::test]
async fn a_link_card_s_detail_is_the_card_s_requirement() {
    let (snapshot, bench) = bench().await;
    let from = Row::From {
        child: ids::REQ_DRV_1,
        parent: ids::REQ_PLT_1,
    };
    let mut view = agy_view(&bench, snapshot.clone(), Row::Requirement(ids::REQ_DRV_1));
    bench.key(&mut view, KeyCode::Char('v'));
    let _ = bench.emit.take();
    bench.key(&mut view, KeyCode::Char('j'));
    assert_eq!(view.selected, Some(from));
    assert_eq!(details(&bench.emit.take()), [ids::REQ_PLT_1]);
    bench.reply(&mut view, &detail_reply(ids::REQ_PLT_1).await);
    assert_eq!(
        view.detail.as_ref().map(|detail| detail.requirement.id),
        Some(ids::REQ_PLT_1),
        "the card's detail is kept"
    );
    let text = drawn(&view, &bench, 60, 40);
    assert!(text.contains("\u{2500} W-PLT-1 \u{2500}"), "{text}");
    bench.key(&mut view, KeyCode::Char('k'));
    assert_eq!(details(&bench.emit.take()), [ids::REQ_DRV_1]);

    let mut view = bench.view(snapshot.clone());
    view.owner = Some(Owner::Workspace);
    view.selected = Some(Row::Requirement(ids::REQ_PLT_1));
    bench.key(&mut view, KeyCode::Char('v'));
    let _ = bench.emit.take();
    bench.key(&mut view, KeyCode::Char('j'));
    assert_eq!(
        view.selected,
        Some(Row::Split {
            parent: ids::REQ_PLT_1,
            child: ids::REQ_DRV_1
        })
    );
    assert_eq!(details(&bench.emit.take()), [ids::REQ_DRV_1]);
    bench.reply(&mut view, &detail_reply(ids::REQ_DRV_1).await);
    assert_eq!(
        view.detail.as_ref().map(|detail| detail.requirement.id),
        Some(ids::REQ_DRV_1)
    );

    // `v` on the `↑ from` row: the graph reads the card's, the tree the row's anchor again.
    let mut view = agy_view(&bench, snapshot, from);
    bench.key(&mut view, KeyCode::Char('v'));
    assert_eq!(view.selected, Some(from));
    assert_eq!(details(&bench.emit.take()), [ids::REQ_PLT_1]);
    bench.key(&mut view, KeyCode::Char('v'));
    assert_eq!(view.selected, Some(from));
    assert_eq!(details(&bench.emit.take()), [ids::REQ_DRV_1]);
}

/// R1 F2: the tree keeps M1's anchor on its link rows: the `↑ from` and `⇢` rows read
/// nothing new, their detail is the anchor's, and the writes act on the anchor.
#[tokio::test]
async fn the_tree_s_link_rows_keep_their_anchor() {
    let (snapshot, bench) = bench().await;
    let mut view = agy_view(&bench, snapshot.clone(), Row::Requirement(ids::REQ_DRV_1));
    bench.key(&mut view, KeyCode::Char('j'));
    assert!(matches!(view.selected, Some(Row::From { .. })));
    assert!(details(&bench.emit.take()).is_empty(), "the same anchor");
    bench.reply(&mut view, &detail_reply(ids::REQ_PLT_1).await);
    assert!(view.detail.is_none(), "not the row's anchor");
    bench.key(&mut view, KeyCode::Char('e'));
    assert!(
        matches!(&view.mode, Mode::Requirement(form) if matches!(form.target, super::super::FormTarget::Amend { id, .. } if id == ids::REQ_DRV_1)),
        "the anchor's amend: {:?}",
        view.mode
    );

    let mut view = bench.view(snapshot);
    view.owner = Some(Owner::Workspace);
    view.selected = Some(Row::Split {
        parent: ids::REQ_PLT_1,
        child: ids::REQ_DRV_1,
    });
    bench.key(&mut view, KeyCode::Char('W'));
    assert!(
        matches!(&view.mode, Mode::Withdraw(form) if form.id() == ids::REQ_PLT_1),
        "the anchor's withdraw: {:?}",
        view.mode
    );
}

/// R1 F2 (D5): `e`, `W` and `n` on another owner's card (or another workspace's) are refused
/// with a notice naming whose it is, and nothing is sent; on the owner's own card and an
/// item card they act as before, and `a` is unchanged.
#[tokio::test]
async fn writes_on_another_owner_s_card_are_refused() {
    let (snapshot, bench) = bench().await;
    let from = Row::From {
        child: ids::REQ_DRV_1,
        parent: ids::REQ_PLT_1,
    };
    let split = Row::Split {
        parent: ids::REQ_PLT_1,
        child: ids::REQ_DRV_1,
    };
    let cases = [
        (
            snapshot.clone(),
            Owner::Project(ids::PROJECT_AGY),
            from,
            "@platform",
        ),
        (snapshot.clone(), Owner::Workspace, split, "agy"),
        (
            with_outside_plt_1(snapshot.clone()),
            Owner::Project(ids::PROJECT_AGY),
            from,
            "another workspace",
        ),
    ];
    for (snapshot, owner, row, whose) in cases {
        let mut view = bench.view(snapshot);
        view.owner = Some(owner);
        view.selected = Some(row);
        bench.key(&mut view, KeyCode::Char('v'));
        assert_eq!(view.selected, Some(row));
        let _ = bench.emit.take();
        for code in ['e', 'W', 'n'] {
            assert_eq!(bench.key(&mut view, KeyCode::Char(code)), Handled::Consumed);
            let actions = bench.emit.take();
            assert!(actions.is_empty(), "`{code}` on {whose}'s: {actions:?}");
            assert!(matches!(view.mode, Mode::Browse), "`{code}` opened no form");
            assert_eq!(
                view.notice,
                Some(Notice::Info(format!(
                    "that requirement is {whose}'s: Enter goes there"
                ))),
                "`{code}` on {whose}'s"
            );
        }
        bench.key(&mut view, KeyCode::Char('a'));
        assert!(matches!(view.mode, Mode::NewArea(_)), "`a` is unchanged");
    }

    // The owner's own card, and an item card (its covered requirement's, as before).
    for (row, id) in [
        (Row::Requirement(ids::REQ_DRV_1), ids::REQ_DRV_1),
        (FIX_1_ROW, ids::REQ_DRV_1_1),
    ] {
        let mut view = agy_view(&bench, snapshot.clone(), row);
        bench.key(&mut view, KeyCode::Char('v'));
        bench.key(&mut view, KeyCode::Char('e'));
        assert!(
            matches!(&view.mode, Mode::Requirement(form) if matches!(form.target, super::super::FormTarget::Amend { id: got, .. } if got == id)),
            "{row:?}: {:?}",
            view.mode
        );
    }
}

/// R1 F2: a rebound `Enter` is named by the refusal; with none bound it says whose alone.
#[tokio::test]
async fn the_refusal_names_the_key_that_goes_there() {
    let (snapshot, mut bench) = bench().await;
    let from = Row::From {
        child: ids::REQ_DRV_1,
        parent: ids::REQ_PLT_1,
    };
    bench.keys =
        crate::keys::load_str("version = 1\n[requirements]\nopen = \"f3\"\n").expect("loads");
    let open = bench.keys.label(
        views::WORKSPACES_REQUIREMENTS,
        crate::keys::Act::RequirementsOpen,
    );
    assert_eq!(open.as_deref(), Some("F3"));
    let mut view = agy_view(&bench, snapshot.clone(), from);
    bench.key(&mut view, KeyCode::Char('v'));
    bench.key(&mut view, KeyCode::Char('e'));
    assert_eq!(
        view.notice,
        Some(Notice::Info(
            "that requirement is @platform's: F3 goes there".to_owned()
        ))
    );

    bench.keys = crate::keys::load_str("version = 1\n[requirements]\nopen = []\n").expect("loads");
    let mut view = agy_view(&bench, snapshot, from);
    bench.key(&mut view, KeyCode::Char('v'));
    bench.key(&mut view, KeyCode::Char('e'));
    assert_eq!(
        view.notice,
        Some(Notice::Info("that requirement is @platform's".to_owned()))
    );
}

/// R1 L6: a restore whose row the read no longer holds moves neither the view nor the
/// cursor; a bare `graph` ends the filter's typing as a row restore does.
#[tokio::test]
async fn a_failed_restore_keeps_the_view_and_a_bare_graph_ends_the_filter_typing() {
    let (snapshot, bench) = bench().await;
    let gone = Row::Split {
        parent: ids::REQ_ENT_1,
        child: ids::REQ_DRV_1_2,
    };
    let cursor = format!("graph|{}", gone.cursor(None));
    let mut view = bench.view(snapshot.clone());
    let at = view.selected;
    assert!(!view.restore_row(&cursor, &bench.ctx()));
    assert_eq!(view.view, View::Tree, "the view stays");
    assert_eq!(view.selected, at, "the cursor stays");

    let mut view = bench.view(snapshot);
    bench.key(&mut view, KeyCode::Char('/'));
    bench.typed(&mut view, "STO");
    assert!(matches!(view.mode, Mode::Filter { .. }));
    assert!(view.restore_row("graph", &bench.ctx()));
    assert_eq!(view.view, View::Graph);
    assert!(matches!(view.mode, Mode::Browse), "the typing ended");
    assert_eq!(view.filter, "STO", "the filter stays applied");
}
