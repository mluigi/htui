//! The Backlog's item writes: the item form, edits, mints, divergence and `$EDITOR` outcomes.

use super::*;

// ---- MOD-13 milestone 2: new and edit ----------------------------------------------------

/// Blueprint E4: a terminal's `N` may or may not carry SHIFT; both read the form.
#[tokio::test]
async fn n_reads_the_item_form_on_the_selected_project_with_and_without_shift() {
    use htui_core::fixtures::ids::PROJECT_HTUI;
    let bench = Bench::new().await;
    for modifiers in [KeyModifiers::NONE, KeyModifiers::SHIFT] {
        let mut tab = bench.tab();
        assert_eq!(
            tab.on_key(
                KeyEvent::new(KeyCode::Char('N'), modifiers),
                &mut bench.ctx()
            ),
            Handled::Consumed
        );
        let requests = sent(&bench);
        assert!(
            matches!(
                requests.as_slice(),
                [StoreRequest::ItemForm { project, item: None }] if *project == PROJECT_HTUI
            ),
            "{modifiers:?}: {requests:?}"
        );
    }
}

/// D7: `e` reads the selected item's form; with nothing selected it sends nothing.
#[tokio::test]
async fn e_reads_the_selected_item_and_nothing_without_a_selection() {
    use htui_core::fixtures::ids::PROJECT_HTUI;
    let bench = Bench::new().await;
    let Selection::Item(first) = bench.first else {
        panic!("the first row is an item")
    };
    let mut tab = bench.tab();
    assert_eq!(
        press(&mut tab, &bench, KeyCode::Char('e')),
        Handled::Consumed
    );
    let requests = sent(&bench);
    assert!(
        matches!(
            requests.as_slice(),
            [StoreRequest::ItemForm { project, item: Some(id) }]
                if *project == PROJECT_HTUI && *id == first
        ),
        "{requests:?}"
    );

    let mut empty = BacklogTab::new();
    assert_eq!(
        press(&mut empty, &bench, KeyCode::Char('e')),
        Handled::Consumed
    );
    assert!(sent(&bench).is_empty());
    assert!(empty.opening.is_none());
}

/// D8: the reply opens the form in the detail pane, and it captures the list's and the
/// shell's letters.
#[tokio::test]
async fn the_item_form_reply_opens_the_form_and_it_captures() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    let before = drawn(&tab, &bench);
    open_with(&mut tab, &bench, &store, KeyCode::Char('N')).await;
    for code in [KeyCode::Char('j'), KeyCode::Char('q'), KeyCode::Char('3')] {
        assert_eq!(press(&mut tab, &bench, code), Handled::Consumed, "{code:?}");
    }
    assert_eq!(tab.selected, Some(bench.first), "the cursor did not move");
    assert!(sent(&bench).is_empty(), "nothing was read");
    let frame = drawn(&tab, &bench);
    assert!(frame.contains(" New item \u{b7} htui "), "{frame}");
    assert_ne!(frame, before);

    press(&mut tab, &bench, KeyCode::Esc);
    assert!(tab.item_form.is_none(), "Esc closes it");
    assert_eq!(
        drawn(&tab, &bench),
        before,
        "and the pane is the detail again"
    );
}

/// Blueprint E8: a form opens only on the answer to the read `N`/`e` sent.
#[tokio::test]
async fn an_item_form_reply_nobody_asked_for_opens_nothing() {
    use htui_core::fixtures::ids::{PROJECT_AGY, PROJECT_HTUI};
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    let unasked = served(
        &store,
        &StoreRequest::ItemForm {
            project: PROJECT_HTUI,
            item: None,
        },
    )
    .await;
    tab.on_reply(&unasked, &mut bench.ctx());
    assert!(tab.item_form.is_none(), "no `N`, no form");

    press(&mut tab, &bench, KeyCode::Char('N'));
    let _ = sent(&bench);
    let other = served(
        &store,
        &StoreRequest::ItemForm {
            project: PROJECT_AGY,
            item: None,
        },
    )
    .await;
    tab.on_reply(&other, &mut bench.ctx());
    assert!(
        tab.item_form.is_none(),
        "another project's answer opens nothing"
    );
    assert!(errors(&bench.actions()).is_empty());
}

/// MOD-22 review M-1: a paste reaches the open item form's focused field.
#[tokio::test]
async fn a_paste_goes_to_the_open_item_form() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    open_with(&mut tab, &bench, &store, KeyCode::Char('N')).await;
    assert_eq!(tab.on_paste("Pasted", &mut bench.ctx()), Handled::Consumed);
    let request = saved(&mut tab, &bench);
    assert!(
        matches!(&request, StoreRequest::MintItem { spec, .. } if spec.title == "Pasted"),
        "{request:?}"
    );
}

#[tokio::test]
async fn ctrl_s_on_a_blank_title_refuses_in_the_form_and_sends_nothing() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    open_with(&mut tab, &bench, &store, KeyCode::Char('N')).await;
    assert_eq!(tab.on_key(ctrl('s'), &mut bench.ctx()), Handled::Consumed);
    let actions = bench.actions();
    assert!(
        actions.is_empty(),
        "nothing sent, nothing reported: {actions:?}"
    );
    assert_eq!(
        notice(&tab),
        Some(htui_core::model::SpecError::BlankTitle.to_string())
    );
}

#[tokio::test]
async fn an_unchanged_edit_says_nothing_to_save_and_sends_nothing() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    open_with(&mut tab, &bench, &store, KeyCode::Char('e')).await;
    assert_eq!(tab.on_key(ctrl('s'), &mut bench.ctx()), Handled::Consumed);
    assert!(bench.actions().is_empty());
    assert_eq!(
        notice(&tab).as_deref(),
        Some(htui_core::model::item_spec::NOTHING_TO_SAVE)
    );
}

/// D5, D6: only the title, at the version the form's read carried.
#[tokio::test]
async fn a_changed_title_sends_edit_item_with_only_the_title_at_the_read_version() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let Selection::Item(first) = bench.first else {
        panic!("the first row is an item")
    };
    let title = format!(
        "{} v2",
        store
            .item(first)
            .await
            .expect("read")
            .expect("the item")
            .title
    );
    let mut tab = bench.tab();
    let request = an_edit_saved(&mut tab, &bench, &store).await;
    assert!(
        matches!(
            &request,
            StoreRequest::EditItem {
                id,
                expected_version: 1,
                changes,
                reason: htui_core::model::EditReason::Edited,
            } if *id == first && *changes == htui_core::model::SpecChanges {
                    title: Some(title.clone()),
                    ..htui_core::model::SpecChanges::default()
                }
        ),
        "{request:?}"
    );
}

/// D9, A5: the form closes, the item's seven reads go out again and the list re-reads,
/// with the cursor where it was.
#[tokio::test]
async fn an_applied_edit_closes_the_form_and_re_reads_the_item_keeping_the_selection() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let Selection::Item(first) = bench.first else {
        panic!("the first row is an item")
    };
    let mut tab = bench.tab();
    let request = an_edit_saved(&mut tab, &bench, &store).await;
    let reply = served(&store, &request).await;
    assert!(matches!(reply, StoreReply::ItemWritten { .. }), "{reply:?}");
    tab.on_reply(&reply, &mut bench.ctx());
    assert!(tab.item_form.is_none(), "the form closed");
    assert_eq!(tab.selected, Some(bench.first));

    let requests = sent(&bench);
    let names: Vec<&str> = requests.iter().map(StoreRequest::name).collect();
    assert_eq!(requests.len(), 8, "{names:?}");
    let per_item = requests
        .iter()
        .filter(|request| match request {
            StoreRequest::Item(id)
            | StoreRequest::Runs(id)
            | StoreRequest::Documents(id)
            | StoreRequest::Notes(id)
            | StoreRequest::ItemRequirements(id)
            | StoreRequest::Links { id, .. }
            | StoreRequest::PromptPreview { item: id, .. } => *id == first,
            _ => false,
        })
        .count();
    assert_eq!(per_item, 7, "{names:?}");
    assert_eq!(
        items_reads(&requests.into_iter().map(Action::Store).collect::<Vec<_>>()).len(),
        1
    );
}

/// Review M1: an `e` whose reply lands after the cursor moved opens nothing, so the form
/// cannot edit an item the header no longer names.
#[tokio::test]
async fn an_edit_reply_after_the_cursor_moved_opens_nothing() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    press(&mut tab, &bench, KeyCode::Char('e'));
    let requests = sent(&bench);
    let [read @ StoreRequest::ItemForm { .. }] = requests.as_slice() else {
        panic!("one form read: {requests:?}")
    };
    press(&mut tab, &bench, KeyCode::Char('j'));
    assert_ne!(tab.selected, Some(bench.first), "the cursor moved");
    let _ = sent(&bench);

    let reply = served(&store, read).await;
    tab.on_reply(&reply, &mut bench.ctx());
    assert!(tab.item_form.is_none(), "no form for the old item");
    assert!(tab.opening.is_none(), "the opening is spent");
    assert!(bench.actions().is_empty(), "nothing read, nothing reported");
}

/// Review M1: an applied edit re-reads the item only while it is still selected; once a list
/// moved the cursor off it, the list re-read alone follows, so the Body cannot show the
/// edited item under the new selection's header.
#[tokio::test]
async fn an_applied_edit_after_the_selection_moved_reads_only_the_list() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let Selection::Item(first) = bench.first else {
        panic!("the first row is an item")
    };
    let mut tab = bench.tab();
    let request = an_edit_saved(&mut tab, &bench, &store).await;
    let others: Vec<ItemSummary> = bench
        .items
        .iter()
        .filter(|item| item.id != first)
        .cloned()
        .collect();
    tab.on_reply(&items_reply(others), &mut bench.ctx());
    assert_ne!(tab.selected, Some(bench.first), "the list moved the cursor");
    let _ = sent(&bench);

    let reply = served(&store, &request).await;
    assert!(matches!(reply, StoreReply::ItemWritten { .. }), "{reply:?}");
    tab.on_reply(&reply, &mut bench.ctx());
    assert!(tab.item_form.is_none(), "the form closed");
    let requests = sent(&bench);
    let names: Vec<&str> = requests.iter().map(StoreRequest::name).collect();
    assert_eq!(per_item_reads(&requests, first), 0, "{names:?}");
    assert_eq!(
        items_reads(&requests.into_iter().map(Action::Store).collect::<Vec<_>>()).len(),
        1,
        "{names:?}"
    );
}

/// D9, A5: a minted item is never in the loaded rows, so the reveal clears the filter and
/// the next list selects it.
#[tokio::test]
async fn an_applied_mint_closes_the_form_clears_the_filter_and_reveals_it() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = BacklogTab {
        filter: done_only(),
        ..bench.tab()
    };
    let request = a_mint_saved(&mut tab, &bench, &store).await;
    let reply = served(&store, &request).await;
    let StoreReply::ItemWritten { item: minted, .. } = reply else {
        panic!("a mint answers ItemWritten, not {reply:?}")
    };
    tab.on_reply(&reply, &mut bench.ctx());
    assert!(tab.item_form.is_none(), "the form closed");
    assert!(tab.filter.is_empty(), "the filter is cleared");
    assert_eq!(
        tab.pending_reveal,
        Some(PendingReveal {
            id: minted,
            key: "ANA-3".to_owned(),
            focus: None,
            close_out: false,
        })
    );
    let actions = bench.actions();
    assert_eq!(items_reads(&actions), [(ItemFilter::default(), false)]);
    assert_eq!(actions.len(), 1, "{actions:?}");

    let list = served(&store, &tab.filter.to_request(&bench.scope)).await;
    tab.on_reply(&list, &mut bench.ctx());
    assert_eq!(tab.selected, Some(Selection::Item(minted)));
    assert!(errors(&bench.actions()).is_empty());
}

// ---- MOD-13 milestone 3: the divergence view -------------------------------------------

/// Milestone 3 D3, D5: a stale edit opens the view; `Esc` returns to the form with its text
/// and its token, and the next save is the same stale one.
#[tokio::test]
async fn a_diverged_edit_opens_the_view_and_esc_keeps_the_text_and_token() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    in_the_view(&mut tab, &bench, &store).await;
    assert!(errors(&bench.actions()).is_empty());

    assert_eq!(press(&mut tab, &bench, KeyCode::Esc), Handled::Consumed);
    assert!(view(&tab).is_none(), "the view closed");
    assert!(tab.item_form.is_some(), "the form stays");
    assert_eq!(
        notice(&tab),
        Some(divergence::still_behind(2, Some("Ctrl+s")))
    );

    let again = saved(&mut tab, &bench);
    assert!(
        matches!(
            &again,
            StoreRequest::EditItem {
                expected_version: 1,
                changes,
                reason: htui_core::model::EditReason::Edited,
                ..
            } if changes.title.as_deref().is_some_and(|title| title.ends_with(" mine"))
        ),
        "the token never moved and the text is kept: {again:?}"
    );
}

/// D1: a divergence opens the view only on the form whose save it answers.
#[tokio::test]
async fn a_divergence_for_another_item_or_token_is_dropped() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    let Selection::Item(first) = bench.first else {
        panic!("the first row is an item")
    };
    open_with(&mut tab, &bench, &store, KeyCode::Char('e')).await;
    store
        .update_item(
            first,
            1,
            htui_core::model::ItemPatch {
                title: Some("Theirs".to_owned()),
                author_id: htui_core::fixtures::ids::USER,
                reason: "elsewhere".to_owned(),
                ..htui_core::model::ItemPatch::default()
            },
        )
        .await
        .expect("their edit");
    type_into(&mut tab, &bench, " mine");
    let request = saved(&mut tab, &bench);
    let StoreReply::ItemDiverged(real) = served(&store, &request).await else {
        panic!("a divergence")
    };
    let mut late = real.as_ref().clone();
    late.ancestor.version = 7;
    let mut other = real.as_ref().clone();
    other.head.id = ItemId::new();
    for stray in [late, other] {
        tab.on_reply(&StoreReply::ItemDiverged(Box::new(stray)), &mut bench.ctx());
        assert!(view(&tab).is_none());
        assert_eq!(
            tab.item_form.as_ref().and_then(ItemForm::busy),
            Some(Busy::Editing)
        );
    }
    tab.on_reply(&StoreReply::ItemDiverged(real), &mut bench.ctx());
    assert!(view(&tab).is_some(), "the real one still opens it");
}

/// D5, D6: `m` rebases the form on the head, and Ctrl+S lands a resolution there.
#[tokio::test]
async fn m_rebases_and_ctrl_s_sends_a_resolution_at_the_head() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    in_the_view(&mut tab, &bench, &store).await;
    assert_eq!(
        press(&mut tab, &bench, KeyCode::Char('m')),
        Handled::Consumed
    );
    assert!(view(&tab).is_none());
    assert_eq!(
        notice(&tab),
        Some(divergence::rebased_on(2, Some("Ctrl+s")))
    );
    let request = saved(&mut tab, &bench);
    assert!(
        matches!(
            &request,
            StoreRequest::EditItem {
                expected_version: 2,
                changes,
                reason: htui_core::model::EditReason::DivergenceResolution,
                ..
            } if changes.title.as_deref().is_some_and(|title| title.ends_with(" mine"))
                && *changes == htui_core::model::SpecChanges {
                    title: changes.title.clone(),
                    ..htui_core::model::SpecChanges::default()
                }
        ),
        "{request:?}"
    );
    let reply = served(&store, &request).await;
    assert!(
        matches!(
            &reply,
            StoreReply::ItemWritten {
                outcome: ItemWrite::Edited { version: 3, .. },
                ..
            }
        ),
        "{reply:?}"
    );
    tab.on_reply(&reply, &mut bench.ctx());
    assert!(tab.item_form.is_none(), "the form closed");
}

/// D8: a resolution that is itself stale re-opens the view, its ancestor the rebased head.
#[tokio::test]
async fn a_second_divergence_after_a_rebase_reopens_the_view() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    let (first, _) = in_the_view(&mut tab, &bench, &store).await;
    press(&mut tab, &bench, KeyCode::Char('m'));
    store
        .update_item(
            first,
            2,
            htui_core::model::ItemPatch {
                priority: Some(42),
                author_id: htui_core::fixtures::ids::USER,
                reason: "elsewhere again".to_owned(),
                ..htui_core::model::ItemPatch::default()
            },
        )
        .await
        .expect("their second edit");
    let request = saved(&mut tab, &bench);
    let reply = served(&store, &request).await;
    let StoreReply::ItemDiverged(divergence) = &reply else {
        panic!("a second divergence: {reply:?}")
    };
    assert_eq!(divergence.ancestor.version, 2);
    assert_eq!(
        tab.item_form.as_ref().and_then(ItemForm::token),
        Some(2),
        "the reply answers this token"
    );
    tab.on_reply(&reply, &mut bench.ctx());
    let open = view(&tab).expect("the view re-opened");
    assert_eq!((open.ancestor_version(), open.head_version()), (2, 3));
}

/// D4: the view draws over the whole tab area, the list pane included.
#[tokio::test]
async fn the_view_takes_the_whole_tab_area() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    let (_, key) = in_the_view(&mut tab, &bench, &store).await;
    let frame = drawn(&tab, &bench);
    assert!(
        frame.contains(&divergence::header(&key, 1, 2)),
        "the header in\n{frame}"
    );
    let other = &bench.items[1].key;
    assert_ne!(*other, key);
    assert!(!frame.contains(other.as_str()), "no list row in\n{frame}");
    let slug = &bench.projects[0].slug;
    assert!(
        !frame.contains(&format!("{slug} ")),
        "no list header in\n{frame}"
    );

    press(&mut tab, &bench, KeyCode::Esc);
    let frame = drawn(&tab, &bench);
    assert!(
        frame.contains(&format!(" Edit {key} (v1) ")),
        "the form again in\n{frame}"
    );
    assert!(frame.contains(slug.as_str()), "the list again in\n{frame}");
}

#[tokio::test]
async fn a_scope_change_closes_the_open_view() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    in_the_view(&mut tab, &bench, &store).await;
    tab.on_scope_change(&bench.scope);
    assert!(tab.item_form.is_none());
}

/// A reveal would drop the half-resolved edit, as it would the form.
#[tokio::test]
async fn a_reveal_while_the_view_is_open_asks_to_close_it_first() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    in_the_view(&mut tab, &bench, &store).await;
    let target = RevealTarget::Item {
        id: htui_core::fixtures::ids::HTUI_ANA_2,
        key: "ANA-2".to_owned(),
    };
    assert!(tab.reveal(&target, &mut bench.ctx()));
    let actions = bench.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Error(sentence)] if sentence == CLOSE_THE_FIELD_FIRST),
        "{actions:?}"
    );
    assert!(view(&tab).is_some(), "the view stays");
    assert_eq!(tab.selected, Some(bench.first));
}

/// §10.1, §10.2: a mint `Failed` that may follow a COMMIT keeps the text, hedges and re-reads
/// the whole list, so the filter cannot hide the item the notice asks to look for.
#[tokio::test]
async fn a_store_failed_mint_keeps_the_text_hedges_and_re_reads_unfiltered() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = BacklogTab {
        filter: done_only(),
        ..bench.tab()
    };
    let _ = a_mint_saved(&mut tab, &bench, &store).await;
    let why = htui_core::store::StoreError::Backend("the server went away".to_owned()).to_string();
    tab.on_reply(
        &StoreReply::Failed {
            request: item_writes::MINT_NAME,
            message: why.clone(),
        },
        &mut bench.ctx(),
    );
    let form = tab.item_form.as_ref().expect("the form stays");
    assert_eq!(form.busy(), None);
    assert_eq!(
        notice(&tab),
        Some(mint_may_have_landed(&why, Some("Ctrl+s")))
    );
    assert!(tab.filter.is_empty(), "the filter is cleared");
    let actions = bench.actions();
    assert_eq!(items_reads(&actions), [(ItemFilter::default(), false)]);
    assert_eq!(
        actions.len(),
        1,
        "one read, no error of the tab's own: {actions:?}"
    );

    let retry = saved(&mut tab, &bench);
    assert!(
        matches!(&retry, StoreRequest::MintItem { spec, .. } if spec.title == "Fresh item"),
        "the text is kept: {retry:?}"
    );
}

/// §10.1: a refusal given before the insert wrote nothing; it is said plainly, nothing is
/// re-read and the filter stays.
#[tokio::test]
async fn a_refused_mint_keeps_the_text_and_says_why_without_hedging_or_re_reading() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = BacklogTab {
        filter: done_only(),
        ..bench.tab()
    };
    let _ = a_mint_saved(&mut tab, &bench, &store).await;
    let why = htui_core::store::StoreError::Constraint("that kind is gone".to_owned()).to_string();
    tab.on_reply(
        &StoreReply::Failed {
            request: item_writes::MINT_NAME,
            message: why.clone(),
        },
        &mut bench.ctx(),
    );
    assert_eq!(notice(&tab), Some(why));
    assert_eq!(tab.item_form.as_ref().and_then(ItemForm::busy), None);
    assert_eq!(tab.filter, done_only(), "the filter stays");
    assert!(
        bench.actions().is_empty(),
        "nothing re-read, nothing reported"
    );
}

/// Review L4: a store-failed mint that lands after a scope change closed its form keeps its
/// hedge, on the status line, as the one error the tab raises of its own; nothing is re-read.
#[tokio::test]
async fn a_store_failed_mint_with_its_form_gone_is_hedged_on_the_status_line() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    let _ = a_mint_saved(&mut tab, &bench, &store).await;
    tab.on_scope_change(&bench.scope);
    let why = htui_core::store::StoreError::Backend("the server went away".to_owned()).to_string();
    tab.on_reply(
        &StoreReply::Failed {
            request: item_writes::MINT_NAME,
            message: why.clone(),
        },
        &mut bench.ctx(),
    );
    let actions = bench.actions();
    let [Action::Error(sentence)] = actions.as_slice() else {
        panic!("one status-line hedge, nothing re-read: {actions:?}");
    };
    assert!(sentence.starts_with(&why), "{sentence:?}");
    assert!(sentence.contains("may have been written"), "{sentence:?}");
    // Round 2: nothing is re-read and no form is open, so neither is promised.
    assert!(!sentence.contains("re-read"), "{sentence:?}");
    assert!(!sentence.contains("Ctrl+s"), "{sentence:?}");
    assert_eq!(*sentence, mint_may_have_landed_in_the_old_scope(&why));
    assert!(tab.item_form.is_none());
}

/// Review L4: a refused mint wrote nothing, and `App` already reports its `Failed`, so with
/// its form gone the tab adds nothing.
#[tokio::test]
async fn a_refused_mint_with_its_form_gone_adds_nothing() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    let _ = a_mint_saved(&mut tab, &bench, &store).await;
    tab.on_scope_change(&bench.scope);
    let why = htui_core::store::StoreError::Constraint("that kind is gone".to_owned()).to_string();
    tab.on_reply(
        &StoreReply::Failed {
            request: item_writes::MINT_NAME,
            message: why,
        },
        &mut bench.ctx(),
    );
    assert!(bench.actions().is_empty());
}

/// D2, A8: a refused form read opens nothing, and the tab adds no error to the one `App`
/// already reports.
#[tokio::test]
async fn a_failed_item_form_read_opens_nothing_and_adds_no_error() {
    use htui_core::fixtures::ids::PROJECT_HTUI;
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    press(&mut tab, &bench, KeyCode::Char('N'));
    let _ = sent(&bench);
    tab.on_reply(
        &StoreReply::Failed {
            request: item_writes::FORM_NAME,
            message: format!("store unreachable: {}", htui_store::DATABASE_UNREACHABLE),
        },
        &mut bench.ctx(),
    );
    assert!(tab.item_form.is_none());
    assert!(tab.opening.is_none(), "the opening is forgotten");
    assert!(
        bench.actions().is_empty(),
        "no Action::Error of the tab's own"
    );

    let late = served(
        &store,
        &StoreRequest::ItemForm {
            project: PROJECT_HTUI,
            item: None,
        },
    )
    .await;
    tab.on_reply(&late, &mut bench.ctx());
    assert!(tab.item_form.is_none(), "a late answer opens nothing");
}

/// A7, E8: a scope change closes the form and forgets a read in flight.
#[tokio::test]
async fn a_scope_change_closes_the_item_form_and_forgets_the_opening() {
    use htui_core::fixtures::ids::PROJECT_HTUI;
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    open_with(&mut tab, &bench, &store, KeyCode::Char('N')).await;
    tab.on_scope_change(&bench.scope);
    assert!(tab.item_form.is_none(), "the form closed");

    let mut tab = bench.tab();
    press(&mut tab, &bench, KeyCode::Char('N'));
    let _ = sent(&bench);
    tab.on_scope_change(&bench.scope);
    assert!(tab.opening.is_none());
    let late = served(
        &store,
        &StoreRequest::ItemForm {
            project: PROJECT_HTUI,
            item: None,
        },
    )
    .await;
    tab.on_reply(&late, &mut bench.ctx());
    assert!(
        tab.item_form.is_none(),
        "the old scope's answer opens nothing"
    );
}

/// Review M2, E7: the project picker's reload re-targets the open form; the typed text stays.
#[tokio::test]
async fn the_project_picker_reloads_and_the_reply_retargets_keeping_the_text() {
    use htui_core::fixtures::ids::PROJECT_AGY;
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    a_project_moved(&mut tab, &bench, &store).await;

    let reply = served(
        &store,
        &StoreRequest::ItemForm {
            project: PROJECT_AGY,
            item: None,
        },
    )
    .await;
    tab.on_reply(&reply, &mut bench.ctx());
    let form = tab.item_form.as_ref().expect("the form stays");
    assert_eq!(form.busy(), None);
    assert_eq!(form.project(), PROJECT_AGY);
    assert!(bench.actions().is_empty(), "nothing else is read");

    let request = saved(&mut tab, &bench);
    assert!(
        matches!(
            &request,
            StoreRequest::MintItem { project, spec }
                if *project == PROJECT_AGY && spec.title == "Fresh item"
        ),
        "the text is kept: {request:?}"
    );
}

/// Review M2, E7: a refused reload settles the form with the reason; `Esc` then closes it.
#[tokio::test]
async fn a_refused_reload_settles_the_form_with_a_notice_and_esc_closes_it() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    a_project_moved(&mut tab, &bench, &store).await;

    let why = format!("store unreachable: {}", htui_store::DATABASE_UNREACHABLE);
    tab.on_reply(
        &StoreReply::Failed {
            request: item_writes::FORM_NAME,
            message: why.clone(),
        },
        &mut bench.ctx(),
    );
    let form = tab.item_form.as_ref().expect("the form stays");
    assert_eq!(form.busy(), None);
    assert_eq!(notice(&tab), Some(why));
    assert!(
        bench.actions().is_empty(),
        "no Action::Error of the tab's own"
    );

    assert_eq!(press(&mut tab, &bench, KeyCode::Esc), Handled::Consumed);
    assert!(tab.item_form.is_none(), "Esc closes it");
}

/// A reveal would drop the half-typed item, as it would a half-edited filter.
#[tokio::test]
async fn a_reveal_while_the_item_form_is_open_asks_to_close_it_first() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    open_with(&mut tab, &bench, &store, KeyCode::Char('N')).await;
    let target = RevealTarget::Item {
        id: htui_core::fixtures::ids::HTUI_ANA_2,
        key: "ANA-2".to_owned(),
    };
    assert!(tab.reveal(&target, &mut bench.ctx()));
    let actions = bench.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Error(sentence)] if sentence == CLOSE_THE_FIELD_FIRST),
        "{actions:?}"
    );
    assert!(tab.item_form.is_some());
    assert_eq!(tab.selected, Some(bench.first));
}

/// MOD-52: `ctrl-c` quits from inside the item form, as from every text field.
#[tokio::test]
async fn ctrl_c_passes_through_the_open_item_form() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    open_with(&mut tab, &bench, &store, KeyCode::Char('N')).await;
    assert_eq!(tab.on_key(ctrl('c'), &mut bench.ctx()), Handled::Pass);
    assert!(tab.item_form.is_some());
}

// ---- MOD-13 milestone 4: the $EDITOR round-trip ------------------------------------------

/// D3: Ctrl+E on the body reaches the loop as an `EditExternally`, and nothing is read.
#[tokio::test]
async fn ctrl_e_on_the_body_emits_an_external_edit_for_the_loop() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let Selection::Item(first) = bench.first else {
        panic!("the first row is an item")
    };
    let item = store.item(first).await.expect("read").expect("the item");
    let mut tab = bench.tab();
    open_with(&mut tab, &bench, &store, KeyCode::Char('e')).await;
    to_body(&mut tab, &bench);
    assert_eq!(tab.on_key(ctrl('e'), &mut bench.ctx()), Handled::Consumed);
    let actions = bench.actions();
    assert!(
        matches!(
            actions.as_slice(),
            [Action::EditExternally(edit)]
                if edit.stem == format!("{}-body", item.key) && edit.text == item.body
        ),
        "{actions:?}"
    );
}

/// D1: on a one-line field Ctrl+E is consumed, so it never reaches a global binding.
#[tokio::test]
async fn ctrl_e_on_the_title_is_consumed_and_emits_nothing() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    open_with(&mut tab, &bench, &store, KeyCode::Char('e')).await;
    assert_eq!(tab.on_key(ctrl('e'), &mut bench.ctx()), Handled::Consumed);
    assert!(bench.actions().is_empty());
}

/// D4: the outcome reaches the open form, and Ctrl+S sends the body alone at the read version.
#[tokio::test]
async fn the_outcome_reaches_the_open_form_and_ctrl_s_saves_the_body() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    open_with(&mut tab, &bench, &store, KeyCode::Char('e')).await;
    to_body(&mut tab, &bench);
    assert_eq!(tab.on_key(ctrl('e'), &mut bench.ctx()), Handled::Consumed);
    assert_eq!(bench.actions().len(), 1, "the handoff");
    tab.on_external_edit(
        ExternalEditOutcome::Edited("New body.".to_owned()),
        &mut bench.ctx(),
    );
    assert_eq!(
        notice(&tab).as_deref(),
        Some(crate::editor::edited(Some("Ctrl+s")).as_str())
    );
    let request = saved(&mut tab, &bench);
    assert!(
        matches!(
            &request,
            StoreRequest::EditItem {
                expected_version: 1,
                changes,
                reason: htui_core::model::EditReason::Edited,
                ..
            } if *changes == htui_core::model::SpecChanges {
                    body: Some("New body.".to_owned()),
                    ..htui_core::model::SpecChanges::default()
                }
        ),
        "{request:?}"
    );
}

/// D4, milestone 5 D7: with no form open the outcome reaches the active sub-tab; Body asked
/// for nothing and drops it.
#[tokio::test]
async fn an_outcome_with_no_form_open_is_dropped() {
    let bench = Bench::new().await;
    let mut tab = bench.tab();
    tab.on_external_edit(
        ExternalEditOutcome::Edited("x".to_owned()),
        &mut bench.ctx(),
    );
    assert!(tab.item_form.is_none());
    assert!(bench.actions().is_empty());
}

// ---- MOD-13 milestone 5: $EDITOR outcomes to the detail sub-tab --------------------------

/// Milestone 5 D7: with no item form, the outcome goes to the active sub-tab.
#[tokio::test]
async fn an_outcome_with_no_item_form_reaches_the_active_sub_tab() {
    let bench = Bench::new().await;
    let mut tab = bench.tab();
    let probe = OutcomeProbe::default();
    let seen = Rc::clone(&probe.seen);
    tab.detail = only(probe);
    tab.on_external_edit(
        ExternalEditOutcome::Edited("x".to_owned()),
        &mut bench.ctx(),
    );
    assert_eq!(
        *seen.borrow(),
        [ExternalEditOutcome::Edited("x".to_owned())]
    );
    assert!(bench.actions().is_empty());
}

/// Milestone 5 D7: an open item form takes the outcome; the sub-tab sees nothing.
#[tokio::test]
async fn an_open_item_form_takes_the_outcome_not_the_sub_tab() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let mut tab = bench.tab();
    open_with(&mut tab, &bench, &store, KeyCode::Char('e')).await;
    let probe = OutcomeProbe::default();
    let seen = Rc::clone(&probe.seen);
    tab.detail = only(probe);
    to_body(&mut tab, &bench);
    assert_eq!(tab.on_key(ctrl('e'), &mut bench.ctx()), Handled::Consumed);
    tab.on_external_edit(
        ExternalEditOutcome::Edited("New body.".to_owned()),
        &mut bench.ctx(),
    );
    assert_eq!(
        notice(&tab).as_deref(),
        Some(crate::editor::edited(Some("Ctrl+s")).as_str())
    );
    assert!(seen.borrow().is_empty());
}

/// Milestone 5 E4: a compose read answered while a form captures above the detail opens
/// nothing; with the form closed, the same reply reaches the sub-tab.
#[tokio::test]
async fn a_compose_read_answered_under_an_open_form_opens_nothing() {
    let bench = Bench::new().await;
    let Selection::Item(item) = bench.first else {
        panic!("the first row is an item")
    };
    let mut tab = bench.tab();
    tab.detail = only(ComposeProbe::default());
    press(&mut tab, &bench, KeyCode::Char('f'));
    assert!(tab.form.is_some(), "the filter form is open");
    tab.on_reply(&StoreReply::NoteForm { item }, &mut bench.ctx());
    assert!(
        !tab.detail.captures_input(),
        "the guard held the reply back"
    );

    press(&mut tab, &bench, KeyCode::Esc);
    assert!(tab.form.is_none(), "Esc closed the filter form");
    tab.on_reply(&StoreReply::NoteForm { item }, &mut bench.ctx());
    assert!(tab.detail.captures_input());
}

/// Milestone 5 E4: `a` in Notes, then `l` before its `NoteForm` answers. The reply reaches
/// only the active sub-tab, so back on Notes nothing captures (and `e` could not have opened
/// the item form over a hidden area).
#[tokio::test]
async fn a_compose_read_answered_after_the_strip_moved_opens_nothing() {
    let bench = Bench::new().await;
    let Selection::Item(item) = bench.first else {
        panic!("the first row is an item")
    };
    let mut tab = bench.tab();
    tab.detail.on_item_change(Some(item));
    assert!(tab.detail.select_id(NotesTab::ID));
    assert_eq!(
        press(&mut tab, &bench, KeyCode::Char('a')),
        Handled::Consumed
    );
    assert!(
        bench.actions().iter().any(|action| matches!(
            action,
            Action::Store(StoreRequest::NoteForm { item: asked }) if *asked == item
        )),
        "`a` sent the NoteForm read"
    );
    press(&mut tab, &bench, KeyCode::Char('l'));
    assert_ne!(
        tab.detail.active_id(),
        Some(NotesTab::ID),
        "the strip moved"
    );

    tab.on_reply(&StoreReply::NoteForm { item }, &mut bench.ctx());
    assert!(tab.detail.select_id(NotesTab::ID));
    assert!(
        !tab.detail.captures_input(),
        "no area opened on the hidden Notes pane"
    );
}

// ---- MOD-112 M5 D12: a draft's form, accepted or rejected ---------------------------------

/// A pending draft for `agy`, proposed from htui's plan step: `draft:1` on the demo store.
async fn agy_draft(store: &MemStore) -> htui_core::model::Draft {
    use htui_core::fixtures::ids;
    use htui_core::model::{DraftId, NewDraft};
    use htui_core::store::{DraftStore as _, StepFence};
    store
        .propose_draft(
            StepFence::Unleased,
            NewDraft {
                id: DraftId::new(),
                project_id: ids::PROJECT_AGY,
                kind_id: ids::KIND_AGY_FIX,
                title: "Parse the flag".to_owned(),
                body: "The `--flag` value is dropped.".to_owned(),
                step: ids::STEP_PLAN,
            },
        )
        .await
        .expect("the draft is proposed")
}

/// What a waiting row's `Enter` reveals for `draft`.
fn draft_target(draft: &htui_core::model::Draft) -> RevealTarget {
    RevealTarget::Draft {
        draft: draft.reference(),
        item: Some(htui_core::fixtures::ids::HTUI_ANA_2),
        key: draft.reference().to_string(),
    }
}

/// The draft revealed on `tab` and its one `DraftForm` read answered from `store`: the form is
/// open on it.
async fn draft_opened(
    tab: &mut BacklogTab,
    bench: &Bench,
    store: &MemStore,
    draft: &htui_core::model::Draft,
) {
    assert!(Tab::reveal(tab, &draft_target(draft), &mut bench.ctx()));
    let requests = sent(bench);
    let [read @ StoreRequest::DraftForm { .. }] = requests.as_slice() else {
        panic!("one draft form read: {requests:?}")
    };
    let reply = served(store, read).await;
    tab.on_reply(&reply, &mut bench.ctx());
    assert!(
        tab.item_form.is_some(),
        "the reply opened the form: {reply:?}"
    );
}

/// The draft as the store holds it now.
async fn stored_draft(store: &MemStore, id: DraftId) -> htui_core::model::Draft {
    use htui_core::store::DraftStore as _;
    store
        .draft(id)
        .await
        .expect("read")
        .expect("the draft exists")
}

/// D12: a draft reveal reads the draft's form and nothing else; the cursor stays.
#[tokio::test]
async fn a_draft_reveal_requests_the_draft_form() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let draft = agy_draft(&store).await;
    let mut tab = bench.tab();
    assert!(Tab::reveal(
        &mut tab,
        &draft_target(&draft),
        &mut bench.ctx()
    ));
    let requests = sent(&bench);
    assert!(
        matches!(
            requests.as_slice(),
            [StoreRequest::DraftForm { draft: id }] if *id == draft.id
        ),
        "{requests:?}"
    );
    assert_eq!(tab.selected, Some(bench.first), "the cursor did not move");
    assert!(tab.item_form.is_none(), "the form waits for the read");
}

/// D12: the reply opens the new-item form in the draft's target project, its kind, title and
/// body the draft's, priority `0`, the rest blank, titled by the draft's reference.
#[tokio::test]
async fn the_draft_form_is_prefilled_in_the_target_project() {
    use htui_core::fixtures::ids;
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let draft = agy_draft(&store).await;
    let mut tab = bench.tab();
    draft_opened(&mut tab, &bench, &store, &draft).await;
    let form = tab.item_form.as_ref().expect("the form is open");
    assert_eq!(form.project(), ids::PROJECT_AGY);
    assert_eq!(item_form::title(form), "Draft draft:1 \u{b7} agy");
    assert_eq!(form.busy(), None);

    let frame = drawn(&tab, &bench);
    assert!(frame.contains(" Draft draft:1 \u{b7} agy "), "{frame}");
    insta::with_settings!({ snapshot_path => "../snapshots" }, {
        insta::assert_snapshot!("draft_form", frame);
    });

    let request = saved(&mut tab, &bench);
    let StoreRequest::AcceptDraft {
        draft: id,
        project,
        spec,
    } = request
    else {
        panic!("a draft form saves an AcceptDraft: {request:?}")
    };
    assert_eq!(id, draft.id);
    assert_eq!(project, ids::PROJECT_AGY);
    assert_eq!(spec.kind_id, ids::KIND_AGY_FIX);
    assert_eq!(spec.title, "Parse the flag");
    assert_eq!(spec.body, "The `--flag` value is dropped.");
    assert_eq!(spec.priority, 0);
    assert!(spec.required_tags.is_empty() && spec.touched_paths.is_empty());
    assert_eq!(spec.step_graph_id, None);
}

/// D12: `ctrl-s` sends the form as edited as an `AcceptDraft`; the applied accept closes the
/// form, reveals the new item as a mint does, and re-reads the waiting list once.
#[tokio::test]
async fn saving_a_draft_form_sends_accept_draft() {
    use htui_core::fixtures::ids;
    use htui_core::model::DraftStatus;
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let draft = agy_draft(&store).await;
    let mut tab = bench.tab();
    draft_opened(&mut tab, &bench, &store, &draft).await;
    type_into(&mut tab, &bench, " now");
    let request = saved(&mut tab, &bench);
    assert!(
        matches!(
            &request,
            StoreRequest::AcceptDraft { draft: id, project, spec }
                if *id == draft.id
                    && *project == ids::PROJECT_AGY
                    && spec.title == "Parse the flag now"
        ),
        "{request:?}"
    );
    assert_eq!(
        tab.item_form.as_ref().and_then(ItemForm::busy),
        Some(Busy::Minting)
    );

    let reply = served(&store, &request).await;
    let StoreReply::ItemWritten {
        item,
        outcome: ItemWrite::Minted { key },
    } = &reply
    else {
        panic!("the accept mints: {reply:?}")
    };
    tab.on_reply(&reply, &mut bench.ctx());
    assert!(tab.item_form.is_none(), "the accept closed the form");
    assert_eq!(
        stored_draft(&store, draft.id).await.status,
        DraftStatus::Accepted
    );
    let requests = sent(&bench);
    let waiting = requests
        .iter()
        .filter(
            |request| matches!(request, StoreRequest::Waiting { scope } if *scope == bench.scope),
        )
        .count();
    assert_eq!(waiting, 1, "one waiting re-read: {requests:?}");
    assert!(
        requests
            .iter()
            .any(|request| matches!(request, StoreRequest::Items { .. })),
        "the new item {key} ({item}) is revealed through a list read: {requests:?}"
    );
}

/// D12: `ctrl-r` rejects the draft the form is open on; the reply closes the form, says so on
/// the status line and re-reads the waiting list. In a new-item form it does nothing.
#[tokio::test]
async fn the_reject_key_sends_reject_draft_only_in_draft_mode() {
    use htui_core::model::DraftStatus;
    let bench = Bench::new().await;
    let store = MemStore::demo();

    let mut new = bench.tab();
    open_with(&mut new, &bench, &store, KeyCode::Char('N')).await;
    new.on_key(ctrl('r'), &mut bench.ctx());
    assert!(sent(&bench).is_empty(), "a new-item form sends nothing");
    assert!(new.item_form.is_some(), "and stays open");
    let hint = new
        .item_form
        .as_ref()
        .map(|form| form.key_hint(&bench.keys))
        .unwrap_or_default();
    assert!(!hint.contains("reject"), "{hint}");
    // Review R1 L4a: nor does the `?` box list it there.
    assert!(!Tab::offers(&new, Act::DraftReject));

    let draft = agy_draft(&store).await;
    let mut tab = bench.tab();
    draft_opened(&mut tab, &bench, &store, &draft).await;
    let hint = tab
        .item_form
        .as_ref()
        .map(|form| form.key_hint(&bench.keys))
        .unwrap_or_default();
    assert_eq!(hint, "Ctrl+s accept \u{b7} Ctrl+r reject \u{b7} Esc later");
    assert!(Tab::offers(&tab, Act::DraftReject), "the `?` box lists it");
    assert_eq!(tab.on_key(ctrl('r'), &mut bench.ctx()), Handled::Consumed);
    let requests = sent(&bench);
    let [request @ StoreRequest::RejectDraft { draft: id }] = requests.as_slice() else {
        panic!("one reject: {requests:?}")
    };
    assert_eq!(*id, draft.id);

    let reply = served(&store, request).await;
    assert!(
        matches!(reply, StoreReply::DraftRejected { .. }),
        "{reply:?}"
    );
    tab.on_reply(&reply, &mut bench.ctx());
    assert!(tab.item_form.is_none(), "the reject closed the form");
    assert_eq!(
        stored_draft(&store, draft.id).await.status,
        DraftStatus::Rejected
    );
    let actions = bench.actions();
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, Action::Error(said) if said == "draft:1 rejected")),
        "{actions:?}"
    );
    assert!(
        actions.iter().any(|action| matches!(
            action,
            Action::Store(StoreRequest::Waiting { scope }) if *scope == bench.scope
        )),
        "{actions:?}"
    );
}

/// D12: a draft reveal over an open form says to close it first and reads nothing.
#[tokio::test]
async fn a_draft_reveal_with_an_open_form_asks_to_close_it() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let draft = agy_draft(&store).await;
    let mut tab = bench.tab();
    open_with(&mut tab, &bench, &store, KeyCode::Char('N')).await;
    assert!(Tab::reveal(
        &mut tab,
        &draft_target(&draft),
        &mut bench.ctx()
    ));
    let actions = bench.actions();
    assert!(
        matches!(actions.as_slice(), [Action::Error(sentence)] if sentence == CLOSE_THE_FIELD_FIRST),
        "{actions:?}"
    );
    let form = tab.item_form.as_ref().expect("the open form stays");
    assert!(item_form::title(form).starts_with("New item"));
}

/// D12: `Esc` closes the draft's form and sends nothing: the draft stays pending.
#[tokio::test]
async fn esc_leaves_the_draft_pending() {
    use htui_core::model::DraftStatus;
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let draft = agy_draft(&store).await;
    let mut tab = bench.tab();
    draft_opened(&mut tab, &bench, &store, &draft).await;
    assert_eq!(press(&mut tab, &bench, KeyCode::Esc), Handled::Consumed);
    assert!(tab.item_form.is_none(), "Esc closes the form");
    assert!(bench.actions().is_empty(), "nothing is sent");
    assert_eq!(
        stored_draft(&store, draft.id).await.status,
        DraftStatus::Pending
    );
}

/// D12, review R1 L4c: an accept of a draft decided meanwhile is refused; the form closes, the
/// status line says why, and the waiting list is read again, so the row goes.
#[tokio::test]
async fn an_accept_of_a_draft_decided_elsewhere_closes_the_form() {
    use htui_core::fixtures::ids;
    use htui_core::store::DraftStore as _;
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let draft = agy_draft(&store).await;
    let mut tab = bench.tab();
    draft_opened(&mut tab, &bench, &store, &draft).await;
    store
        .reject_draft(draft.id, ids::USER, None)
        .await
        .expect("decided elsewhere");
    let request = saved(&mut tab, &bench);
    let reply = served(&store, &request).await;
    let StoreReply::Failed {
        request: name,
        message,
    } = &reply
    else {
        panic!("a decided draft refuses the accept: {reply:?}")
    };
    assert_eq!(*name, item_writes::ACCEPT_NAME);
    assert!(item_writes::accept_refused(message), "{message}");
    tab.on_reply(&reply, &mut bench.ctx());
    assert!(tab.item_form.is_none(), "the form closes");
    assert_decided_elsewhere(&bench.actions(), &bench, "draft:1 is already rejected");
}

/// The tab's own actions after a decided-elsewhere refusal: the notice, then one waiting read.
fn assert_decided_elsewhere(actions: &[Action], bench: &Bench, said: &str) {
    let notice = format!("{said}; its form is closed");
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, Action::Error(text) if *text == notice)),
        "the notice `{notice}`: {actions:?}"
    );
    let waiting = actions
        .iter()
        .filter(|action| {
            matches!(
                action,
                Action::Store(StoreRequest::Waiting { scope }) if *scope == bench.scope
            )
        })
        .count();
    assert_eq!(waiting, 1, "one waiting re-read: {actions:?}");
}

/// Review R1 L4c, L9: a reject of a draft accepted meanwhile is refused; the form closes with a
/// notice and the waiting list is read again, as for an accept.
#[tokio::test]
async fn a_reject_of_a_draft_decided_elsewhere_closes_the_form() {
    use htui_core::fixtures::ids;
    use htui_core::model::{AcceptDraft, ItemId, NewItem};
    use htui_core::store::DraftStore as _;
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let draft = agy_draft(&store).await;
    let mut tab = bench.tab();
    draft_opened(&mut tab, &bench, &store, &draft).await;
    store
        .accept_draft(AcceptDraft {
            draft: draft.id,
            item: NewItem {
                id: ItemId::new(),
                project_id: ids::PROJECT_AGY,
                kind_id: ids::KIND_AGY_FIX,
                title: "accepted elsewhere".to_owned(),
                body: String::new(),
                required_tags: Vec::new(),
                touched_paths: Vec::new(),
                priority: 0,
                step_graph_id: None,
                target_id: None,
                created_by: ids::USER,
                box_id: None,
            },
        })
        .await
        .expect("decided elsewhere");
    assert_eq!(tab.on_key(ctrl('r'), &mut bench.ctx()), Handled::Consumed);
    let requests = sent(&bench);
    let [request @ StoreRequest::RejectDraft { .. }] = requests.as_slice() else {
        panic!("one reject: {requests:?}")
    };
    let reply = served(&store, request).await;
    assert!(
        matches!(&reply, StoreReply::Failed { request, .. } if *request == item_writes::REJECT_NAME),
        "{reply:?}"
    );
    tab.on_reply(&reply, &mut bench.ctx());
    assert!(tab.item_form.is_none(), "the form closes");
    assert_decided_elsewhere(&bench.actions(), &bench, "draft:1 is already accepted");
}

/// Review R1 L9: a reject refused for any other reason (here the store is unreachable) settles
/// in the form's notice; the form stays open to try again and nothing is re-read.
#[tokio::test]
async fn a_reject_refused_otherwise_stays_in_the_form() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let draft = agy_draft(&store).await;
    let mut tab = bench.tab();
    draft_opened(&mut tab, &bench, &store, &draft).await;
    assert_eq!(tab.on_key(ctrl('r'), &mut bench.ctx()), Handled::Consumed);
    sent(&bench);
    let message = "store unreachable: connection reset".to_owned();
    tab.on_reply(
        &StoreReply::Failed {
            request: item_writes::REJECT_NAME,
            message: message.clone(),
        },
        &mut bench.ctx(),
    );
    assert_eq!(notice(&tab).as_deref(), Some(message.as_str()));
    let form = tab.item_form.as_ref().expect("the form stays open");
    assert_eq!(form.busy(), None, "settled");
    assert!(sent(&bench).is_empty(), "a refusal re-reads nothing");
}

/// Review R1 L9: `Esc` while a reject is in flight is swallowed, so the reply still finds its
/// form and closes it; a `DraftRejected` that finds no rejecting form (the form was left with
/// `Esc` before any reject) is dropped.
#[tokio::test]
async fn a_draft_rejected_reply_after_esc() {
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let draft = agy_draft(&store).await;
    let mut tab = bench.tab();
    draft_opened(&mut tab, &bench, &store, &draft).await;
    assert_eq!(tab.on_key(ctrl('r'), &mut bench.ctx()), Handled::Consumed);
    let requests = sent(&bench);
    let [request @ StoreRequest::RejectDraft { .. }] = requests.as_slice() else {
        panic!("one reject: {requests:?}")
    };
    assert_eq!(press(&mut tab, &bench, KeyCode::Esc), Handled::Consumed);
    assert_eq!(
        tab.item_form.as_ref().and_then(ItemForm::busy),
        Some(Busy::Rejecting),
        "Esc is swallowed while the reject is in flight"
    );
    let reply = served(&store, request).await;
    tab.on_reply(&reply, &mut bench.ctx());
    assert!(tab.item_form.is_none(), "the reply closes the form");
    bench.actions();

    let other = agy_draft(&store).await;
    let mut left = bench.tab();
    draft_opened(&mut left, &bench, &store, &other).await;
    assert_eq!(press(&mut left, &bench, KeyCode::Esc), Handled::Consumed);
    assert!(left.item_form.is_none(), "Esc leaves the form");
    bench.actions();
    left.on_reply(
        &StoreReply::DraftRejected {
            draft: other.reference(),
        },
        &mut bench.ctx(),
    );
    assert!(left.item_form.is_none());
    assert!(
        bench.actions().is_empty(),
        "a reply with no form is dropped"
    );
}

/// Review R1 L4b: a draft whose target is outside the TUI's scope titles the form by the target
/// slug the read answered, and the picker names it so.
#[tokio::test]
async fn a_draft_outside_the_scope_names_its_target() {
    use htui_core::fixtures::ids;
    use htui_core::model::{DraftId, NewDraft};
    use htui_core::store::{DraftStore as _, StepFence};
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let draft = store
        .propose_draft(
            StepFence::Unleased,
            NewDraft {
                id: DraftId::new(),
                project_id: ids::PROJECT_VULKAN,
                kind_id: ids::KIND_VULKAN_FEAT,
                title: "Outside".to_owned(),
                body: String::new(),
                step: ids::STEP_PLAN,
            },
        )
        .await
        .expect("the draft is proposed");
    assert!(
        bench
            .projects
            .iter()
            .all(|known| known.project_id != ids::PROJECT_VULKAN),
        "the bench's scope lacks the target"
    );
    let mut tab = bench.tab();
    draft_opened(&mut tab, &bench, &store, &draft).await;
    let form = tab.item_form.as_ref().expect("the form is open");
    assert_eq!(
        item_form::title(form),
        format!("Draft {} \u{b7} vulkan-tutorials", draft.reference())
    );
}

// ---- MOD-154 D8: status request review modal ---------------------------------------------

/// Proposes a status request on `FEAT-1` (`RUN_1` `plan` step) in `store`.
async fn feat_1_status_request(
    store: &MemStore,
    requested_status: htui_core::model::Status,
    resolution: Option<htui_core::model::Resolution>,
    reason: &str,
) -> htui_core::model::StatusRequest {
    use htui_core::model::{NewStatusRequest, StatusRequestId};
    use htui_core::store::{DraftStore as _, StepFence};
    store
        .propose_status_request(
            StepFence::Unleased,
            NewStatusRequest {
                id: StatusRequestId::new(),
                requested_status,
                resolution,
                reason: reason.to_owned(),
                step: htui_core::fixtures::ids::STEP_PLAN,
            },
        )
        .await
        .expect("status request proposed")
}

fn status_request_target(req: &htui_core::model::StatusRequest) -> RevealTarget {
    RevealTarget::StatusRequest {
        id: req.id,
        item: req.item_id,
        key: "FEAT-1".to_owned(),
    }
}

async fn status_request_opened(
    tab: &mut BacklogTab,
    bench: &Bench,
    store: &MemStore,
    req: &htui_core::model::StatusRequest,
) {
    assert!(Tab::reveal(
        tab,
        &status_request_target(req),
        &mut bench.ctx()
    ));
    let requests = sent(bench);
    let [read @ StoreRequest::StatusRequestForm { .. }] = requests.as_slice() else {
        panic!("one status request form read: {requests:?}");
    };
    let reply = served(store, read).await;
    tab.on_reply(&reply, &mut bench.ctx());
    assert!(
        tab.status_request.is_some(),
        "the reply opened the modal: {reply:?}"
    );
}

/// D8: revealing a status request sends `StatusRequestForm`, leaves the cursor where it was, and
/// opens the review modal with `STATUS_REQUEST_CONFIRM` stack and `Act::DraftReject` offered.
#[tokio::test]
async fn a_status_request_reveal_opens_the_review_modal() {
    use htui_core::model::Status;
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let req = feat_1_status_request(&store, Status::Blocked, None, "waiting on api").await;
    let mut tab = bench.tab();

    status_request_opened(&mut tab, &bench, &store, &req).await;
    assert_eq!(tab.selected, Some(bench.first));
    assert_eq!(tab.key_stack(), Some(views::STATUS_REQUEST_CONFIRM));
    assert!(Tab::offers(&tab, Act::DraftReject));
    assert!(Tab::covers_panes(&tab));
    assert_eq!(Tab::key_hint(&tab, 100, &bench.ctx()), None);

    let frame = drawn(&tab, &bench);
    assert!(frame.contains("Status request"), "{frame}");
    assert!(frame.contains("FEAT-1: open \u{2192} blocked"), "{frame}");
    assert!(frame.contains("from: plan "), "{frame}");
    assert!(frame.contains("reason: waiting on api"), "{frame}");
    assert!(frame.contains("y accept"), "{frame}");
    assert!(frame.contains("Ctrl+r reject"), "{frame}");
    assert!(frame.contains("n/Esc close"), "{frame}");
}

/// D8: `y` on an `open`/`blocked` request sends `AcceptStatusRequest`, applies on reply, closes
/// the modal, emits a status notice, and re-reads items + selected item (if selected) + `Waiting`.
#[tokio::test]
async fn y_accepts_a_status_request_and_refreshes_items_and_waiting() {
    use htui_core::fixtures::ids;
    use htui_core::model::{DraftStatus, ItemFilter, Status};
    use htui_core::store::DraftStore as _;
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let req = feat_1_status_request(&store, Status::Blocked, None, "blocked on upstream").await;
    let mut tab = bench.tab();
    // Select FEAT-1 so the selected item is also re-read on accept.
    tab.select_item(ids::HTUI_FEAT_1, ids::PROJECT_HTUI, &bench.ctx());
    sent(&bench);

    status_request_opened(&mut tab, &bench, &store, &req).await;
    assert_eq!(
        press(&mut tab, &bench, KeyCode::Char('y')),
        Handled::Consumed
    );
    let requests = sent(&bench);
    let [write @ StoreRequest::AcceptStatusRequest { id }] = requests.as_slice() else {
        panic!("expected one AcceptStatusRequest: {requests:?}");
    };
    assert_eq!(*id, req.id);
    // Keys while in flight do not close or resend.
    assert_eq!(press(&mut tab, &bench, KeyCode::Esc), Handled::Consumed);
    assert!(tab.status_request.is_some());
    assert!(sent(&bench).is_empty());

    let reply = served(&store, write).await;
    tab.on_reply(&reply, &mut bench.ctx());
    assert!(tab.status_request.is_none());

    let actions = bench.actions();
    assert!(
        actions.iter().any(
            |a| matches!(a, Action::Error(msg) if msg.contains("FEAT-1") && msg.contains("blocked"))
        ),
        "expected status notice: {actions:?}"
    );
    assert!(
        actions.iter().any(|a| matches!(
            a,
            Action::Store(StoreRequest::Items { filter, .. }) if *filter == ItemFilter::default()
        )),
        "expected items re-read: {actions:?}"
    );
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, Action::Store(StoreRequest::Item(id)) if *id == ids::HTUI_FEAT_1)),
        "expected selected item re-read: {actions:?}"
    );
    assert!(
        actions.iter().any(|a| matches!(
            a,
            Action::Store(StoreRequest::Waiting { scope }) if *scope == bench.scope
        )),
        "expected waiting re-read: {actions:?}"
    );
    assert_eq!(
        store
            .status_request(req.id)
            .await
            .expect("read")
            .expect("exists")
            .status,
        DraftStatus::Accepted
    );
}

/// D8: `y` on a `closed` request closes the modal and reveals `RevealTarget::CloseOut`, which
/// switches to Runs and opens the close-out checklist without touching `AcceptStatusRequest`.
#[tokio::test]
async fn y_on_a_closed_status_request_opens_close_out_checklist() {
    use htui_core::fixtures::ids;
    use htui_core::model::{DraftStatus, Resolution, Status};
    use htui_core::store::DraftStore as _;
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let req = feat_1_status_request(
        &store,
        Status::Closed,
        Some(Resolution::Done),
        "work complete",
    )
    .await;
    let mut tab = bench.tab();
    status_request_opened(&mut tab, &bench, &store, &req).await;
    let frame = drawn(&tab, &bench);
    assert!(frame.contains("FEAT-1: close as done"), "{frame}");
    assert!(
        frame.contains("accepting opens the close-out checklist"),
        "{frame}"
    );

    assert_eq!(
        press(&mut tab, &bench, KeyCode::Char('y')),
        Handled::Consumed
    );
    assert!(tab.status_request.is_none());
    let requests = sent(&bench);
    assert!(
        !requests
            .iter()
            .any(|r| matches!(r, StoreRequest::AcceptStatusRequest { .. })),
        "closed status request routes to CloseOut instead of AcceptStatusRequest: {requests:?}"
    );
    assert_eq!(tab.selected, Some(Selection::Item(ids::HTUI_FEAT_1)));
    assert_eq!(tab.detail.active_id(), Some(RunsTab::ID));
    assert_eq!(
        store
            .status_request(req.id)
            .await
            .expect("read")
            .expect("exists")
            .status,
        DraftStatus::Pending
    );
}

/// D8: `y` on a closed item's request emits `Action::Error` and leaves the modal open.
#[tokio::test]
async fn y_on_a_closed_item_emits_error_and_keeps_modal_open() {
    use htui_core::fixtures::ids;
    use htui_core::model::{
        AcceptedReconfirm, CloseOutAccept, DocumentId, NewDocument, NewStatusRequest, Status,
        StatusRequestId,
    };
    use htui_core::store::{DraftStore as _, StepFence};
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let checklist = htui_core::store::WorkerStore::close_out_checklist(&store, ids::HTUI_ANA_1)
        .await
        .expect("checklist");
    let reconfirm = checklist
        .suspect
        .iter()
        .map(|row| AcceptedReconfirm {
            requirement: row.requirement.id,
            kind: row.kind,
            version: row.requirement.version,
        })
        .collect();
    htui_core::store::WriteStore::close_out_accepted(
        &store,
        ids::HTUI_ANA_1,
        &CloseOutAccept {
            resolution: checklist.proposed,
            names: None,
            reconfirm,
        },
        NewDocument {
            id: DocumentId::new(),
            item_id: ids::HTUI_ANA_1,
            kind: "summary".to_owned(),
            title: "summary".to_owned(),
            body: String::new(),
            produced_by_step_id: None,
            created_by: ids::USER,
            created_at: chrono::Utc::now(),
        },
        &[],
    )
    .await
    .expect("close ANA-1");
    let req = store
        .propose_status_request(
            StepFence::Unleased,
            NewStatusRequest {
                id: StatusRequestId::new(),
                requested_status: Status::Blocked,
                resolution: None,
                reason: "stuck".to_owned(),
                step: ids::STEP_R3_RESEARCH_A,
            },
        )
        .await
        .expect("propose on closed item");
    let mut tab = bench.tab();
    status_request_opened(&mut tab, &bench, &store, &req).await;
    let frame = drawn(&tab, &bench);
    assert!(
        frame.contains("item is closed; reject this request to dismiss it"),
        "{frame}"
    );

    assert_eq!(
        press(&mut tab, &bench, KeyCode::Char('y')),
        Handled::Consumed
    );
    assert!(tab.status_request.is_some());
    let actions = bench.actions();
    assert!(
        !actions.iter().any(|a| matches!(a, Action::Store(_))),
        "no store request sent on closed item: {actions:?}"
    );
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, Action::Error(msg) if msg.contains("closed"))),
        "expected closed item error: {actions:?}"
    );
}

/// D8: `ctrl-r` sends `RejectStatusRequest`, closes on reply, emits a notice, and re-reads
/// `Waiting`; `n`/`Esc` closes the modal leaving the request pending.
#[tokio::test]
async fn ctrl_r_rejects_and_n_or_esc_leaves_pending() {
    use htui_core::model::{DraftStatus, Status};
    use htui_core::store::DraftStore as _;
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let req = feat_1_status_request(&store, Status::Blocked, None, "maybe later").await;
    let mut tab = bench.tab();
    status_request_opened(&mut tab, &bench, &store, &req).await;

    assert_eq!(
        press(&mut tab, &bench, KeyCode::Char('n')),
        Handled::Consumed
    );
    assert!(tab.status_request.is_none());
    assert!(sent(&bench).is_empty());
    assert_eq!(
        store
            .status_request(req.id)
            .await
            .expect("read")
            .expect("exists")
            .status,
        DraftStatus::Pending
    );

    status_request_opened(&mut tab, &bench, &store, &req).await;
    assert_eq!(tab.on_key(ctrl('r'), &mut bench.ctx()), Handled::Consumed);
    let requests = sent(&bench);
    let [write @ StoreRequest::RejectStatusRequest { id }] = requests.as_slice() else {
        panic!("expected RejectStatusRequest: {requests:?}");
    };
    assert_eq!(*id, req.id);
    let reply = served(&store, write).await;
    tab.on_reply(&reply, &mut bench.ctx());
    assert!(tab.status_request.is_none());
    let actions = bench.actions();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, Action::Error(msg) if msg.contains("rejected"))),
        "expected reject notice: {actions:?}"
    );
    assert!(
        actions.iter().any(|a| matches!(
            a,
            Action::Store(StoreRequest::Waiting { scope }) if *scope == bench.scope
        )),
        "expected waiting re-read: {actions:?}"
    );
    assert_eq!(
        store
            .status_request(req.id)
            .await
            .expect("read")
            .expect("exists")
            .status,
        DraftStatus::Rejected
    );
}

/// D8: a `Failed` reply saying the status request was already decided or gone closes the modal
/// with a notice and re-reads `Waiting`.
#[tokio::test]
async fn decided_elsewhere_on_status_request_closes_modal_and_rereads_waiting() {
    use htui_core::fixtures::ids;
    use htui_core::model::Status;
    use htui_core::store::DraftStore as _;
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let req = feat_1_status_request(&store, Status::Blocked, None, "race").await;
    let mut tab = bench.tab();
    status_request_opened(&mut tab, &bench, &store, &req).await;

    store
        .reject_status_request(req.id, ids::USER, None)
        .await
        .expect("decided elsewhere");
    assert_eq!(
        press(&mut tab, &bench, KeyCode::Char('y')),
        Handled::Consumed
    );
    let requests = sent(&bench);
    let [write @ StoreRequest::AcceptStatusRequest { .. }] = requests.as_slice() else {
        panic!("expected AcceptStatusRequest: {requests:?}");
    };
    let reply = served(&store, write).await;
    assert!(matches!(
        &reply,
        StoreReply::Failed { request, .. } if *request == item_writes::ACCEPT_STATUS_REQUEST_NAME
    ));
    tab.on_reply(&reply, &mut bench.ctx());
    assert!(tab.status_request.is_none());
    let actions = bench.actions();
    assert!(
        actions.iter().any(|a| matches!(
            a,
            Action::Error(msg) if msg.contains("already rejected")
        )),
        "expected decided_elsewhere notice: {actions:?}"
    );
    assert!(
        actions.iter().any(|a| matches!(
            a,
            Action::Store(StoreRequest::Waiting { scope }) if *scope == bench.scope
        )),
        "expected waiting re-read: {actions:?}"
    );
}

/// MOD-154 R1 M2: `NoteForm` / `DocumentForm` arriving while the status request modal is open is
/// dropped so no sub-tab compose area opens behind the modal.
#[tokio::test]
async fn a_compose_read_answered_under_a_status_request_modal_opens_nothing() {
    use crate::hand_written::DocumentFormContext;
    use crate::ui::tabs::backlog::detail::DocumentsTab;
    use htui_core::model::Status;
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let Selection::Item(item) = bench.first else {
        panic!("the first row is an item")
    };
    let req = feat_1_status_request(&store, Status::Blocked, None, "waiting").await;

    let mut tab = bench.tab();
    tab.detail.on_item_change(Some(item));
    assert!(tab.detail.select_id(NotesTab::ID));
    assert_eq!(
        press(&mut tab, &bench, KeyCode::Char('a')),
        Handled::Consumed
    );
    sent(&bench);
    status_request_opened(&mut tab, &bench, &store, &req).await;
    tab.on_reply(&StoreReply::NoteForm { item }, &mut bench.ctx());
    assert!(
        !tab.detail.captures_input(),
        "NoteForm must be dropped while status request modal is open"
    );

    press(&mut tab, &bench, KeyCode::Esc);
    assert!(tab.status_request.is_none());
    assert!(tab.detail.select_id(DocumentsTab::ID));
    assert_eq!(
        press(&mut tab, &bench, KeyCode::Char('a')),
        Handled::Consumed
    );
    sent(&bench);
    status_request_opened(&mut tab, &bench, &store, &req).await;
    tab.on_reply(
        &StoreReply::DocumentForm(Box::new(DocumentFormContext { item, base: None })),
        &mut bench.ctx(),
    );
    assert!(
        !tab.detail.captures_input(),
        "DocumentForm must be dropped while status request modal is open"
    );
}

/// MOD-154 R1 L2: while the status request modal is open over the Backlog, both panes' hints and
/// focus borders stay inactive behind its backdrop.
#[tokio::test]
async fn status_request_modal_hides_list_hint_and_unfocuses_panes() {
    use crate::ui::kit::pane::Focus;
    use htui_core::model::Status;
    let bench = Bench::new().await;
    let store = MemStore::demo();
    let req = feat_1_status_request(&store, Status::Blocked, None, "waiting").await;
    let mut tab = bench.tab();

    status_request_opened(&mut tab, &bench, &store, &req).await;
    assert_eq!(tab.list_hint(Keys::compiled()), None);
    let focuses = tab.focuses(&bench.ctx(), false);
    assert_eq!(
        (focuses.list, focuses.filter, focuses.detail),
        (Focus::Unfocused, Focus::Unfocused, Focus::Unfocused)
    );
    let detail_focuses = tab.focuses(&bench.ctx().with_focus(PaneId::Detail), false);
    assert_eq!(
        (
            detail_focuses.list,
            detail_focuses.filter,
            detail_focuses.detail
        ),
        (Focus::Unfocused, Focus::Unfocused, Focus::Unfocused)
    );
    let frame = drawn(&tab, &bench);
    assert!(!frame.contains(DEFAULT_LIST_HINT), "{frame}");

    press(&mut tab, &bench, KeyCode::Esc);
    assert!(tab.status_request.is_none());
    assert_eq!(
        tab.list_hint(Keys::compiled()).as_deref(),
        Some(DEFAULT_LIST_HINT)
    );
    assert_eq!(tab.focuses(&bench.ctx(), false).list, Focus::Focused);
}
