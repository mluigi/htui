//! The `flow` topic of `tests`.
#![cfg(test)]

use super::*;

/// D199: the pane subscribes for its own item on the first `Runs` reply, and asks for the
/// verdicts on every one.
#[tokio::test]
async fn the_first_runs_reply_subscribes_once_and_asks_for_the_actions() {
    let shell = Shell::new();
    let runs = feat_1_runs().await;
    let mut pane = RunsTab::new();
    pane.on_item_change(Some(ids::HTUI_FEAT_1));
    pane.on_reply(&StoreReply::Runs(runs.clone()), &mut shell.ctx());
    let sent = requests(shell.emit.take());
    assert!(
        matches!(sent.as_slice(), [
            StoreRequest::RunStream { item: streamed },
            StoreRequest::RunActions(asked),
            StoreRequest::RelayView { item: relayed },
        ] if *streamed == ids::HTUI_FEAT_1
            && *asked == ids::HTUI_FEAT_1
            && *relayed == ids::HTUI_FEAT_1),
        "MOD-42 D14: the relay view rides along with the verdicts: {sent:?}"
    );

    pane.on_reply(&StoreReply::Runs(runs.clone()), &mut shell.ctx());
    let sent = requests(shell.emit.take());
    assert!(
        matches!(sent.as_slice(), [
            StoreRequest::RunActions(asked),
            StoreRequest::RelayView { item: relayed },
        ] if *asked == ids::HTUI_FEAT_1 && *relayed == ids::HTUI_FEAT_1),
        "one subscription per item: {sent:?}"
    );

    // An item with no run is subscribed for too: the reply is empty, the item is the pane's.
    pane.on_item_change(Some(ids::HTUI_ANA_2));
    pane.on_reply(&StoreReply::Runs(Vec::new()), &mut shell.ctx());
    let sent = requests(shell.emit.take());
    assert!(
        matches!(sent.as_slice(), [
            StoreRequest::RunStream { item: streamed },
            StoreRequest::RunActions(asked),
            StoreRequest::RelayView { item: relayed },
        ] if *streamed == ids::HTUI_ANA_2
            && *asked == ids::HTUI_ANA_2
            && *relayed == ids::HTUI_ANA_2),
        "{sent:?}"
    );

    // Verdicts for another item are not this pane's.
    let other = verdicts(ids::HTUI_FEAT_1, &runs, true, DocumentId::new());
    pane.on_reply(&StoreReply::RunActions(Box::new(other)), &mut shell.ctx());
    pane.on_key(shift('R'), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(), [Action::Error(sentence)] if sentence == NOT_LOADED),
        "{emitted:?}"
    );
}

/// D171: an `Orch` answer, and a refusal of any orchestrator request, re-read the runs so the
/// pane shows the rows as they are after a compare-and-set miss.
#[tokio::test]
async fn a_refusal_re_reads_the_runs() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    pane.on_reply(
        &StoreReply::Failed {
            request: "retry_step",
            message: "step is `superseded`".to_owned(),
        },
        &mut shell.ctx(),
    );
    assert!(is_one_re_read(
        &requests(shell.emit.take()),
        ids::HTUI_FEAT_1
    ));

    for name in ORCH_NAMES {
        pane.on_reply(
            &StoreReply::Failed {
                request: name,
                message: String::new(),
            },
            &mut shell.ctx(),
        );
        assert!(
            is_one_re_read(&requests(shell.emit.take()), ids::HTUI_FEAT_1),
            "`{name}`"
        );
    }

    pane.on_reply(
        &StoreReply::Orch(OrchReply::CleanedUp {
            run: pane.runs[0].id,
        }),
        &mut shell.ctx(),
    );
    assert!(is_one_re_read(
        &requests(shell.emit.take()),
        ids::HTUI_FEAT_1
    ));

    pane.on_reply(
        &StoreReply::Failed {
            request: "notes",
            message: "not an orchestrator request".to_owned(),
        },
        &mut shell.ctx(),
    );
    assert!(
        shell.emit.is_empty(),
        "another read's refusal is not the pane's"
    );
}

/// D172: every frame but the acknowledgement is an invalidation, all six kinds of it.
#[tokio::test]
async fn a_run_stream_frame_re_reads_the_runs() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    let kinds = [
        FrameKind::Started,
        FrameKind::SessionDone {
            step: ids::STEP_PLAN,
        },
        FrameKind::Rested(Rest {
            run: RunStatus::AwaitingApproval,
            position: Some(1),
            failure: None,
        }),
        FrameKind::Changed,
        FrameKind::Adopted,
        FrameKind::Error("the walk failed".to_owned()),
    ];
    for kind in kinds {
        let name = format!("{kind:?}");
        pane.on_reply(&frame(ids::HTUI_FEAT_1, kind), &mut shell.ctx());
        assert!(
            is_one_re_read(&requests(shell.emit.take()), ids::HTUI_FEAT_1),
            "{name} re-reads"
        );
    }
    pane.on_reply(
        &frame(ids::HTUI_ANA_2, FrameKind::Changed),
        &mut shell.ctx(),
    );
    assert!(
        shell.emit.is_empty(),
        "another item's frame is not this pane's"
    );
}

/// MOD-43 M2 P5: another writer changed the item's rows, so the pane re-reads them, whether
/// the hint names one run or none.
#[tokio::test]
async fn a_hinted_frame_re_reads_the_runs() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    let _ = shell.emit.take();
    for run in [None, Some(ids::RUN_1)] {
        pane.on_reply(
            &StoreReply::RunStream(RunFrame {
                item: ids::HTUI_FEAT_1,
                run,
                kind: FrameKind::Hinted,
            }),
            &mut shell.ctx(),
        );
        assert!(
            is_one_re_read(&requests(shell.emit.take()), ids::HTUI_FEAT_1),
            "a hint for {run:?} re-reads"
        );
    }
}

/// MOD-43 M2 P5, R-51: only `Rested`, `Error` and `Adopted` end a command's wait, so a hint,
/// of the waiting run or of none, keeps the line.
#[tokio::test]
async fn a_hinted_frame_keeps_the_waiting_line() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    let frame = |run, kind| {
        StoreReply::RunStream(RunFrame {
            item: ids::HTUI_FEAT_1,
            run,
            kind,
        })
    };
    let shown = |pane: &_| {
        lines(pane, &shell)
            .iter()
            .any(|line| line.trim() == "waiting for the walk")
    };
    pane.on_reply(
        &frame(Some(ids::RUN_1), FrameKind::Waiting),
        &mut shell.ctx(),
    );
    assert!(shown(&pane));
    for run in [Some(ids::RUN_1), None] {
        pane.on_reply(&frame(run, FrameKind::Hinted), &mut shell.ctx());
        let _ = shell.emit.take();
        assert!(shown(&pane), "a hint for {run:?} keeps the line");
    }
}

/// MOD-43 M2 P5: event rows landed, so the flow asks for its chips, exactly that; the list
/// draws no chips and asks nothing.
#[tokio::test]
async fn an_events_frame_reads_the_chips_in_flow_only() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    let _ = shell.emit.take();
    let events = frame(
        ids::HTUI_FEAT_1,
        FrameKind::Events {
            step: ids::STEP_PLAN,
        },
    );
    pane.on_reply(&events, &mut shell.ctx());
    assert!(shell.emit.take().is_empty(), "the list asks nothing");

    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    assert_eq!(pane.view, View::Flow);
    let _ = shell.emit.take();
    pane.on_reply(&events, &mut shell.ctx());
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(),
            [Action::Store(StoreRequest::ToolCalls { item })] if *item == ids::HTUI_FEAT_1),
        "the flow asks only for the chips: {emitted:?}"
    );
}

/// MOD-43 M2 P5: a hint of another item is not the pane's, in either view.
#[tokio::test]
async fn a_frame_for_another_item_is_dropped() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    let _ = shell.emit.take();
    let kinds = [
        FrameKind::Hinted,
        FrameKind::Events {
            step: ids::STEP_PLAN,
        },
    ];
    for view in [View::List, View::Flow] {
        if pane.view != view {
            pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
            let _ = shell.emit.take();
        }
        assert_eq!(pane.view, view);
        for kind in kinds.clone() {
            let name = format!("{kind:?} in {view:?}");
            pane.on_reply(&frame(ids::HTUI_ANA_2, kind), &mut shell.ctx());
            assert!(shell.emit.take().is_empty(), "{name} is dropped");
        }
    }
}

/// R-41: the sentence of a dropped failure rides the stream's `Error` frame, which keeps the
/// subscription's `seq` and so survives the staleness check an `Orch` `Failed` does not.
#[tokio::test]
async fn a_run_stream_error_frame_reaches_the_status_line() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    pane.on_reply(
        &frame(
            ids::HTUI_FEAT_1,
            FrameKind::Error("the walk failed".to_owned()),
        ),
        &mut shell.ctx(),
    );
    let emitted = shell.emit.take();
    assert!(
        emitted
            .iter()
            .any(|action| matches!(action, Action::Error(s) if s == "the walk failed")),
        "{emitted:?}"
    );
    assert!(is_one_re_read(&requests(emitted), ids::HTUI_FEAT_1));
    pane.on_reply(
        &frame(ids::HTUI_ANA_2, FrameKind::Error("not mine".to_owned())),
        &mut shell.ctx(),
    );
    assert!(
        shell.emit.is_empty(),
        "another item's error is not reported"
    );
}

#[tokio::test]
async fn the_subscription_ack_does_not_re_read() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    pane.on_reply(
        &StoreReply::RunStream(RunFrame::subscribed(ids::HTUI_FEAT_1)),
        &mut shell.ctx(),
    );
    assert!(shell.emit.is_empty(), "the acknowledgement changes nothing");
}

/// D198: a re-read of the same item keeps the cursor on the step it was on, even when a new
/// run lands above it; a step that is gone gives way to the first entry.
#[tokio::test]
async fn a_re_read_keeps_the_cursor_on_its_step() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    let implement = pane.runs[0].steps[2].id;
    assert_eq!(pane.selected_step(), Some(implement));

    let mut newer = feat_1_runs().await.remove(0);
    newer.id = RunId::new();
    newer.steps.clear();
    let mut runs = vec![newer];
    runs.extend(feat_1_runs().await);
    pane.on_reply(&StoreReply::Runs(runs.clone()), &mut shell.ctx());
    assert_eq!(
        pane.selected_step(),
        Some(implement),
        "the cursor follows its step, not its index"
    );

    // The stepless run is an entry of its own, and it is kept too.
    pane.on_key(key(KeyCode::Char('K')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('K')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('K')), &mut shell.ctx());
    assert_eq!(pane.entry_run().map(|run| run.id), Some(runs[0].id));
    pane.on_reply(&StoreReply::Runs(runs.clone()), &mut shell.ctx());
    assert_eq!(pane.entry_run().map(|run| run.id), Some(runs[0].id));
    assert_eq!(pane.selected_step(), None);

    runs.remove(0);
    pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
    assert_eq!(
        pane.selected_step(),
        Some(ids::STEP_PRD),
        "an entry that is gone gives way to the first one"
    );
}

/// A new item's reply re-seats the cursor instead of leaving it on an index of the old one.
#[tokio::test]
async fn a_new_item_takes_the_cursor_with_it() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    assert_eq!(pane.selected_step(), Some(ids::STEP_PLAN));

    pane.on_item_change(Some(ids::HTUI_ANA_2));
    assert_eq!(pane.selected_step(), None);

    pane.on_reply(&StoreReply::Runs(Vec::new()), &mut shell.ctx());
    assert_eq!(
        pane.selected_step(),
        None,
        "an item with no run has no step"
    );
}

#[tokio::test]
async fn v_toggles_the_flow_view_and_is_typed_in_a_modal() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    assert_eq!(pane.view, View::List, "the pane starts on the list");
    assert_eq!(
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx()),
        Handled::Consumed
    );
    assert_eq!(pane.view, View::Flow);
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    assert_eq!(pane.view, View::List);

    pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('x')), &mut shell.ctx());
    assert_eq!(
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx()),
        Handled::Consumed
    );
    assert_eq!(pane.view, View::List, "`v` in the note is a letter");
    assert_eq!(footer(&pane)[1], "v", "and it is typed");
}

#[tokio::test]
async fn j_and_k_in_flow_move_the_same_cursor_across_runs() {
    let shell = Shell::new();
    let first = feat_1_runs().await.remove(0);
    let second = copied_run().await;
    let mut pane = RunsTab::new();
    pane.on_item_change(Some(ids::HTUI_FEAT_1));
    pane.on_reply(
        &StoreReply::Runs(vec![first.clone(), second.clone()]),
        &mut shell.ctx(),
    );
    let _ = shell.emit.take();
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    assert_eq!(pane.graph.borrow().shown_run(), Some(first.id));
    assert_eq!(
        pane.graph.borrow().selected(),
        Some(first.steps[0].id.to_string())
    );

    for _ in 0..4 {
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    }
    assert_eq!(pane.selected_step(), Some(second.steps[0].id));
    assert_eq!(pane.graph.borrow().shown_run(), Some(second.id));
    assert_eq!(
        pane.graph.borrow().selected(),
        Some(second.steps[0].id.to_string())
    );

    pane.on_key(key(KeyCode::Char('K')), &mut shell.ctx());
    assert_eq!(pane.selected_step(), Some(first.steps[3].id));
    assert_eq!(pane.graph.borrow().shown_run(), Some(first.id));
    assert_eq!(
        pane.graph.borrow().selected(),
        Some(first.steps[3].id.to_string())
    );
}

/// ANA-12 invariant 2: the flow's selected node is the list's cursor, so an action key sends
/// exactly what it sends in the list.
#[tokio::test]
async fn action_keys_in_flow_send_what_the_list_sends() {
    for (code, down) in [
        (KeyCode::Char('a'), 1),
        (KeyCode::Char('s'), 3),
        (KeyCode::Enter, 1),
        (KeyCode::Char('r'), 0),
    ] {
        let (_, listed, _) = allowed_emit(key(code), down).await;

        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        assert!(
            matches!(requests(shell.emit.take()).as_slice(),
                [StoreRequest::ToolCalls { item }] if *item == ids::HTUI_FEAT_1),
            "`v` asks only for the chips"
        );
        for _ in 0..down {
            pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        }
        assert_eq!(pane.on_key(key(code), &mut shell.ctx()), Handled::Consumed);
        let flowed = shell.emit.take();
        assert_eq!(flowed.len(), 1, "{code:?} sends one action: {flowed:?}");
        assert_eq!(
            format!("{:?}", flowed[0]),
            format!("{listed:?}"),
            "{code:?} {down} down"
        );
    }
}

#[tokio::test]
async fn plus_minus_and_equals_pass_in_the_list_view() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    for c in ['+', '-', '='] {
        assert_eq!(
            pane.on_key(key(KeyCode::Char(c)), &mut shell.ctx()),
            Handled::Pass,
            "`{c}` is not the list's"
        );
    }

    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    assert_eq!(
        pane.on_key(key(KeyCode::Char('+')), &mut shell.ctx()),
        Handled::Consumed
    );
    assert!(pane.graph.borrow().zoom() > 1.0);
    for c in ['-', '='] {
        assert_eq!(
            pane.on_key(key(KeyCode::Char(c)), &mut shell.ctx()),
            Handled::Consumed,
            "`{c}` is the flow's"
        );
    }
}

#[tokio::test]
async fn page_keys_are_a_no_op_in_flow() {
    let shell = Shell::new();
    let mut pane = RunsTab::new();
    pane.on_item_change(Some(ids::HTUI_FEAT_1));
    let mut runs = vec![stepless_run().await];
    runs.extend(feat_1_runs().await);
    pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    let scroll = pane.scroll;
    for code in [KeyCode::PageDown, KeyCode::PageUp] {
        assert_eq!(pane.on_key(key(code), &mut shell.ctx()), Handled::Consumed);
        assert_eq!(
            pane.scroll, scroll,
            "{code:?} leaves the list's scroll alone"
        );
    }
}

#[tokio::test]
async fn a_runs_re_read_keeps_the_cursor_node_selected() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    let implement = pane.runs[0].steps[2].id;

    let mut runs = vec![stepless_run().await];
    runs.extend(feat_1_runs().await);
    pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
    assert_eq!(pane.selected_step(), Some(implement));
    assert_eq!(pane.graph.borrow().selected(), Some(implement.to_string()));
}

#[tokio::test]
async fn the_flow_view_draws_the_run_line_then_the_canvas() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    let lines = lines(&pane, &shell);
    assert!(lines[0].starts_with("graph"), "{lines:#?}");
    assert!(lines.iter().any(|line| line.contains("prd")), "{lines:#?}");
    assert!(
        !lines.iter().any(|line| line.contains("kind")),
        "no list header: {lines:#?}"
    );
}

#[tokio::test]
async fn a_run_with_no_steps_says_so_in_flow() {
    let shell = Shell::new();
    let mut pane = RunsTab::new();
    pane.on_item_change(Some(ids::HTUI_FEAT_1));
    let mut runs = vec![stepless_run().await];
    runs.extend(feat_1_runs().await);
    pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    let lines = lines(&pane, &shell);
    // Rows 0 and 1 are the run header (review L3).
    assert!(lines[0].starts_with("graph"), "{lines:#?}");
    // MOD-115 M4 L-runs: the canvas under the head is an empty state, its next step under it.
    let at = lines
        .iter()
        .position(|line| line.trim() == NO_STEPS_YET)
        .unwrap_or_else(|| panic!("{lines:#?}"));
    assert!(at >= 2, "under the head: {lines:#?}");
    assert_eq!(lines[at + 1].trim(), NO_STEPS_NEXT, "{lines:#?}");
}

/// MOD-115 M4 L-runs (plan item 2): an item with no run is an empty state whose next step is
/// the start key in force, through the browse stack.
#[tokio::test]
async fn an_item_with_no_run_names_the_key_that_starts_one() {
    let shell = Shell::new();
    let mut pane = RunsTab::new();
    pane.on_item_change(Some(ids::HTUI_ANA_2));
    pane.on_reply(&StoreReply::Runs(Vec::new()), &mut shell.ctx());
    let lines = lines(&pane, &shell);
    let at = lines
        .iter()
        .position(|line| line.trim() == "No runs for this item.")
        .unwrap_or_else(|| panic!("{lines:#?}"));
    assert_eq!(lines[at + 1].trim(), "R starts one", "{lines:#?}");
    assert_eq!(
        no_runs_next(Keys::compiled()),
        "R starts one",
        "the label is the browse stack's"
    );
}

/// MOD-115 M4 L-runs: with no item under the list's cursor the pane is an empty state, its next
/// step the list's motion.
#[tokio::test]
async fn no_item_is_an_empty_state_with_a_next_step() {
    let shell = Shell::new();
    let pane = RunsTab::new();
    let lines = lines(&pane, &shell);
    let at = lines
        .iter()
        .position(|line| line.trim() == "No item selected.")
        .unwrap_or_else(|| panic!("{lines:#?}"));
    assert_eq!(lines[at + 1].trim(), "j/k chooses one", "{lines:#?}");
}

/// MOD-28 review L3: the flow's head is the list's whole run header (the failure, a pending
/// cancel, a queued command), and the cursor step's parked reason under it.
#[tokio::test]
async fn the_flow_view_shows_the_run_s_failure_and_the_cursor_step_s_note() {
    let shell = Shell::new();
    let mut run = feat_1_runs().await.remove(0);
    run.status = RunStatus::Failed;
    run.failure = Some("the box went away".to_owned());
    run.steps[1].status = StepStatus::AwaitingApproval;
    run.steps[1].gate_note = Some("needs a second look".to_owned());
    let mut pane = RunsTab::new();
    pane.on_item_change(Some(ids::HTUI_FEAT_1));
    pane.on_reply(&StoreReply::Runs(vec![run]), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    let lines = lines(&pane, &shell);
    assert!(lines[0].starts_with("graph"), "{lines:#?}");
    assert!(
        lines[1].starts_with("manual"),
        "the run's mode line: {lines:#?}"
    );
    assert!(
        lines[2].contains("the box went away"),
        "the failure: {lines:#?}"
    );
    assert!(
        lines[3].contains("needs a second look"),
        "the cursor step's note: {lines:#?}"
    );
}

/// MOD-37 M5 (ANA-27 T5): the flow's head carries the cursor step's opening lines too, as the
/// list does; a `resumed` step has none.
#[tokio::test]
async fn the_flow_head_shows_the_cursor_steps_opening() {
    let shell = Shell::new();
    let mut run = feat_1_runs().await.remove(0);
    run.steps[1].opening = Some(StepOpening::Handoff);
    run.steps[2].opening = Some(StepOpening::Resumed);
    let mut pane = RunsTab::new();
    pane.on_item_change(Some(ids::HTUI_FEAT_1));
    pane.on_reply(&StoreReply::Runs(vec![run]), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    let lines = lines(&pane, &shell);
    assert!(lines[0].starts_with("graph"), "{lines:#?}");
    assert_eq!(lines[2], "    context not carried;", "{lines:#?}");
    assert_eq!(lines[3], "    handoff prompt only", "{lines:#?}");

    pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    let run = pane.runs[0].clone();
    let head: Vec<String> = pane
        .flow_head(&run, Keys::compiled(), &shell.theme)
        .iter()
        .map(|line| text(line).trim_end().to_owned())
        .collect();
    assert!(
        !head.iter().any(
            |line| line.contains("context not carried") || line.contains("handoff prompt only")
        ),
        "a resumed step's head has no opening line: {head:#?}"
    );
}

/// MOD-28 review H1: a digit in the flow answers the request the flow draws, as in the list.
#[tokio::test]
async fn the_flow_view_draws_the_pending_request_a_digit_answers() {
    let shell = Shell::new();
    let (mut pane, pending) = asking(&shell).await;
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    let _ = shell.emit.take();
    let lines = lines(&pane, &shell);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("asks: execute: cargo test")),
        "the request's summary: {lines:#?}"
    );
    assert!(
        lines.iter().any(|line| line.contains("Allow once")),
        "its strip: {lines:#?}"
    );

    assert_eq!(
        pane.on_key(key(KeyCode::Char('2')), &mut shell.ctx()),
        Handled::Consumed
    );
    let sent = requests(shell.emit.take());
    assert!(
        matches!(sent.as_slice(), [StoreRequest::AnswerPermission { permission, option_id }]
            if *permission == pending.id && option_id == "reject"),
        "{sent:?}"
    );
}

/// MOD-28 review L4: with no request pending, the flow keeps neither `Tab` nor a digit, so
/// both reach the global keys.
#[tokio::test]
async fn tab_and_a_digit_pass_in_flow_with_no_pending_request() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    let _ = shell.emit.take();
    for code in [KeyCode::Tab, KeyCode::BackTab, KeyCode::Char('3')] {
        assert_eq!(
            pane.on_key(key(code), &mut shell.ctx()),
            Handled::Pass,
            "{code:?}"
        );
    }
    assert!(shell.emit.is_empty());
}

#[tokio::test]
async fn the_flow_view_survives_an_item_change() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    pane.on_item_change(Some(ids::HTUI_ANA_2));
    assert_eq!(pane.view, View::Flow);
}

// -----------------------------------------------------------------------------------------
// MOD-72: the tool-call chips (plan D4, D7).
// -----------------------------------------------------------------------------------------

/// One `read` call on `step`.
fn read_on(step: StepId) -> ToolCallCount {
    ToolCallCount {
        step,
        tool_kind: "read".to_owned(),
        calls: 1,
    }
}

/// D4: into the flow asks once; back to the list asks nothing.
#[tokio::test]
async fn v_into_the_flow_asks_for_the_tool_calls_once() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    let sent = requests(shell.emit.take());
    assert!(
        matches!(sent.as_slice(), [StoreRequest::ToolCalls { item }]
            if *item == ids::HTUI_FEAT_1),
        "{sent:?}"
    );
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    assert!(shell.emit.take().is_empty(), "the list never asks");
}

/// D4, blueprint E15: in the flow, every `Runs` reply asks for the chips, last; the list's
/// lists stay as `the_first_runs_reply_subscribes_once_and_asks_for_the_actions` pins them.
#[tokio::test]
async fn a_runs_reply_in_flow_asks_for_the_tool_calls_last() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    let _ = shell.emit.take();
    pane.on_reply(&StoreReply::Runs(feat_1_runs().await), &mut shell.ctx());
    let sent = requests(shell.emit.take());
    assert!(
        matches!(sent.as_slice(), [
            StoreRequest::RunActions(asked),
            StoreRequest::RelayView { item: relayed },
            StoreRequest::ToolCalls { item: counted },
        ] if *asked == ids::HTUI_FEAT_1
            && *relayed == ids::HTUI_FEAT_1
            && *counted == ids::HTUI_FEAT_1),
        "{sent:?}"
    );
}

/// D7: a reply for this item lands in the map and the flow draws it.
#[tokio::test]
async fn a_tool_calls_reply_draws_the_chips_in_flow() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    let _ = shell.emit.take();
    pane.on_reply(
        &StoreReply::ToolCalls {
            item: ids::HTUI_FEAT_1,
            counts: vec![read_on(ids::STEP_PLAN)],
        },
        &mut shell.ctx(),
    );
    assert_eq!(pane.tool_calls[&ids::STEP_PLAN].len(), 1);
    let lines = lines(&pane, &shell);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("\u{2692} read\u{d7}1")),
        "{lines:#?}"
    );
}

/// D4: another item's chips are not this pane's.
#[tokio::test]
async fn a_tool_calls_reply_for_another_item_is_dropped() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    pane.on_reply(
        &StoreReply::ToolCalls {
            item: ids::HTUI_ANA_2,
            counts: vec![read_on(ids::STEP_PLAN)],
        },
        &mut shell.ctx(),
    );
    assert!(pane.tool_calls.is_empty());
}

/// D7: an item change clears the map.
#[tokio::test]
async fn an_item_change_forgets_the_tool_calls() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    pane.on_reply(
        &StoreReply::ToolCalls {
            item: ids::HTUI_FEAT_1,
            counts: vec![read_on(ids::STEP_PLAN)],
        },
        &mut shell.ctx(),
    );
    assert!(!pane.tool_calls.is_empty(), "the reply applied");
    pane.on_item_change(Some(ids::HTUI_ANA_2));
    assert!(pane.tool_calls.is_empty());
}

// -----------------------------------------------------------------------------------------
// MOD-71: the mouse in the flow view (plan D1, D5, D6, D11).
// -----------------------------------------------------------------------------------------

/// `kind` at `(column, row)`, no modifier.
fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

/// A `FEAT-1` pane in the flow, drawn once, so a press has a canvas to land on (blueprint
/// H-9); what `v` asked for is drained.
async fn flowing(shell: &Shell) -> (RunsTab, Vec<String>) {
    let mut pane = pane(shell).await;
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    let _ = shell.emit.take();
    let lines = lines(&pane, shell);
    (pane, lines)
}

/// A blank canvas cell left of every node, on the `1.1` node's text row.
fn blank_cell(lines: &[String]) -> (u16, u16) {
    let (_, row) = cell(lines, "plan");
    assert_eq!(
        lines[usize::from(row)].chars().nth(2),
        Some(' '),
        "{lines:#?}"
    );
    (2, row)
}

/// D1: the flow while browsing takes the mouse; the list, every modal and the artifact view
/// keep the terminal's own text selection.
#[tokio::test]
async fn the_mouse_is_wanted_in_the_flow_while_browsing_only() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    assert!(!pane.wants_mouse(), "the list");
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    assert!(pane.wants_mouse(), "the flow");
    for (opener, name) in [
        (key(KeyCode::Char('x')), "a note"),
        (key(KeyCode::Char('c')), "a y/n"),
        (shift('C'), "a close-out"),
        (key(KeyCode::Char('o')), "a document"),
    ] {
        pane.on_key(opener, &mut shell.ctx());
        assert!(pane.captures_input(), "{name} opened");
        assert!(!pane.wants_mouse(), "{name} keeps the terminal's selection");
        pane.on_key(key(KeyCode::Esc), &mut shell.ctx());
        assert!(pane.wants_mouse(), "{name} closed: the flow again");
    }
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    assert!(!pane.wants_mouse(), "back on the list");
}

/// Review L2: a flow with nothing to click keeps the terminal's selection: no item, an item
/// with no run, and a cursor run with no step yet draw no canvas.
#[tokio::test]
async fn an_empty_flow_does_not_want_the_mouse() {
    let shell = Shell::new();
    let mut pane = RunsTab::new();
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    assert_eq!(pane.view, View::Flow);
    assert!(!pane.wants_mouse(), "no item");

    pane.on_item_change(Some(ids::HTUI_ANA_2));
    assert!(!pane.wants_mouse(), "an item with no run");

    let mut pane = RunsTab::new();
    pane.on_item_change(Some(ids::HTUI_FEAT_1));
    pane.on_reply(
        &StoreReply::Runs(vec![stepless_run().await]),
        &mut shell.ctx(),
    );
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    let _ = shell.emit.take();
    assert_eq!(pane.view, View::Flow);
    assert!(!pane.wants_mouse(), "a run with no step yet");

    let (pane, _) = flowing(&shell).await;
    assert!(pane.wants_mouse(), "a run with steps");
}

/// D6: a click on a node moves the shared cursor to its step, and the flow selects it.
#[tokio::test]
async fn a_click_on_a_node_moves_the_cursor() {
    let shell = Shell::new();
    let (mut pane, lines) = flowing(&shell).await;
    let (column, row) = cell(&lines, "plan");
    assert_eq!(
        pane.on_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), column, row),
            &mut shell.ctx()
        ),
        Handled::Pass,
        "a press changes nothing on screen yet (review L4)"
    );
    assert_eq!(
        pane.on_mouse(
            mouse(MouseEventKind::Up(MouseButton::Left), column, row),
            &mut shell.ctx()
        ),
        Handled::Consumed,
        "the release is the click"
    );
    assert_eq!(pane.selected_step(), Some(ids::STEP_PLAN));
    assert_eq!(
        pane.graph.borrow().selected(),
        Some(ids::STEP_PLAN.to_string())
    );
    assert!(shell.emit.is_empty(), "a click sends nothing");
}

/// D5: a press outside the canvas the last frame drew passes, and so does any press before
/// the first flow frame (plan Risks).
#[tokio::test]
async fn a_press_outside_the_canvas_passes() {
    let shell = Shell::new();
    let (mut drawn, lines) = flowing(&shell).await;
    let (column, row) = cell(&lines, "plan");
    let press = MouseEventKind::Down(MouseButton::Left);
    assert_eq!(
        drawn.on_mouse(mouse(press, 0, 0), &mut shell.ctx()),
        Handled::Pass,
        "the run line is not the canvas"
    );
    assert_eq!(drawn.selected_step(), Some(ids::STEP_PRD));

    let mut pane = pane(&shell).await;
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    assert!(pane.wants_mouse());
    assert_eq!(
        pane.on_mouse(mouse(press, column, row), &mut shell.ctx()),
        Handled::Pass,
        "no frame has drawn a canvas yet"
    );
    assert_eq!(pane.selected_step(), Some(ids::STEP_PRD));
}

/// D5: a pan carried past the pane's edge still reaches the flow and ends there; after it, a
/// drag with no press is nobody's.
#[tokio::test]
async fn a_drag_that_leaves_the_canvas_still_ends() {
    let shell = Shell::new();
    let (mut pane, lines) = flowing(&shell).await;
    let (column, row) = blank_cell(&lines);
    pane.on_mouse(
        mouse(MouseEventKind::Down(MouseButton::Left), column, row),
        &mut shell.ctx(),
    );
    assert!(pane.gesture, "the press started on the canvas");
    assert_eq!(
        pane.on_mouse(
            mouse(MouseEventKind::Drag(MouseButton::Left), column, 0),
            &mut shell.ctx()
        ),
        Handled::Consumed,
        "the drag past the canvas still pans"
    );
    pane.on_mouse(
        mouse(MouseEventKind::Up(MouseButton::Left), column, 0),
        &mut shell.ctx(),
    );
    assert!(!pane.gesture, "the release past the canvas ended it");
    assert_eq!(
        pane.on_mouse(
            mouse(MouseEventKind::Drag(MouseButton::Left), column, row),
            &mut shell.ctx()
        ),
        Handled::Pass,
        "no gesture is live"
    );
}

/// D11: `v`, a modal and an item change each end a live gesture, so its drag is nobody's.
#[tokio::test]
async fn v_an_item_change_and_a_modal_end_a_live_gesture() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    let _ = shell.emit.take();
    let (column, row) = blank_cell(&lines(&pane, &shell));
    let press = mouse(MouseEventKind::Down(MouseButton::Left), column, row);
    let drag = mouse(MouseEventKind::Drag(MouseButton::Left), column, row);

    pane.on_mouse(press, &mut shell.ctx());
    assert!(pane.gesture);
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    assert!(!pane.gesture);
    assert!(
        !pane.graph.borrow().is_dragging(),
        "`v` ended rataflow's too"
    );
    assert_eq!(
        pane.on_mouse(drag, &mut shell.ctx()),
        Handled::Pass,
        "`v` ended it"
    );

    pane.on_mouse(press, &mut shell.ctx());
    assert!(pane.gesture);
    pane.on_key(key(KeyCode::Char('x')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Esc), &mut shell.ctx());
    assert!(!pane.gesture);
    assert!(
        !pane.graph.borrow().is_dragging(),
        "the note ended rataflow's too"
    );
    assert_eq!(
        pane.on_mouse(drag, &mut shell.ctx()),
        Handled::Pass,
        "the note ended it"
    );

    pane.on_mouse(press, &mut shell.ctx());
    assert!(pane.gesture);
    pane.on_item_change(Some(ids::HTUI_FEAT_1));
    pane.on_reply(&StoreReply::Runs(feat_1_runs().await), &mut shell.ctx());
    let _ = shell.emit.take();
    let _ = lines(&pane, &shell);
    assert!(!pane.gesture);
    assert!(
        !pane.graph.borrow().is_dragging(),
        "the item change ended rataflow's too"
    );
    assert_eq!(
        pane.on_mouse(drag, &mut shell.ctx()),
        Handled::Pass,
        "the item change ended it"
    );
}

/// MOD-74 D3, D4: capture lost above the pane ends a live pan, the pane's flag and rataflow's
/// drag state both, so a button held across the off-and-on cannot resume the old anchor.
#[tokio::test]
async fn a_lost_capture_ends_a_live_pan() {
    let shell = Shell::new();
    let (mut pane, lines) = flowing(&shell).await;
    let (column, row) = blank_cell(&lines);
    pane.on_mouse(
        mouse(MouseEventKind::Down(MouseButton::Left), column, row),
        &mut shell.ctx(),
    );
    assert_eq!(
        pane.on_mouse(
            mouse(MouseEventKind::Drag(MouseButton::Left), column + 3, row + 2),
            &mut shell.ctx()
        ),
        Handled::Consumed,
        "the drag pans"
    );
    let before = pane.graph.borrow().viewport();
    pane.on_mouse_lost();
    assert!(!pane.gesture);
    assert!(!pane.graph.borrow().is_dragging());
    assert_eq!(
        pane.on_mouse(
            mouse(MouseEventKind::Drag(MouseButton::Left), column + 6, row + 4),
            &mut shell.ctx()
        ),
        Handled::Pass,
        "no gesture is live"
    );
    assert_eq!(pane.graph.borrow().viewport(), before);
}

/// MOD-74 B-1: a press off the canvas while a gesture is live (its release was never
/// reported) ends it through `end_gesture`, rataflow's drag state included.
#[tokio::test]
async fn a_press_off_the_canvas_ends_a_live_gesture() {
    let shell = Shell::new();
    let (mut pane, lines) = flowing(&shell).await;
    let (column, row) = blank_cell(&lines);
    pane.on_mouse(
        mouse(MouseEventKind::Down(MouseButton::Left), column, row),
        &mut shell.ctx(),
    );
    assert!(pane.gesture);
    assert_eq!(
        pane.on_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
            &mut shell.ctx()
        ),
        Handled::Pass,
        "the run line is not the canvas"
    );
    assert!(!pane.gesture);
    assert!(!pane.graph.borrow().is_dragging());
}

/// MOD-74 D6, blueprint E3: a frame drawn mid-pan (through the pane's `RefCell`, as the app
/// redraws after every consumed drag) re-anchors the pan where the pointer is, so the next
/// drag carries on by whole cells, and the release still ends it.
#[tokio::test]
async fn a_redraw_mid_pan_keeps_the_pan_under_the_pointer() {
    let shell = Shell::new();
    let (mut pane, drawn) = flowing(&shell).await;
    let (column, row) = blank_cell(&drawn);
    let start = pane.graph.borrow().viewport();
    pane.on_mouse(
        mouse(MouseEventKind::Down(MouseButton::Left), column, row),
        &mut shell.ctx(),
    );
    assert_eq!(
        pane.on_mouse(
            mouse(MouseEventKind::Drag(MouseButton::Left), column + 3, row + 2),
            &mut shell.ctx()
        ),
        Handled::Consumed
    );
    let _ = lines(&pane, &shell);
    assert_eq!(
        pane.on_mouse(
            mouse(MouseEventKind::Drag(MouseButton::Left), column + 5, row + 3),
            &mut shell.ctx()
        ),
        Handled::Consumed
    );
    let now = pane.graph.borrow().viewport();
    // Up to float association, as execution_graph's `assert_near` (blueprint H-8, E4).
    let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
    assert!(
        near(now.x, start.x + 5.0) && near(now.y, start.y + 3.0) && near(now.zoom, start.zoom),
        "{start:?} -> {now:?}"
    );
    pane.on_mouse(
        mouse(MouseEventKind::Up(MouseButton::Left), column + 5, row + 3),
        &mut shell.ctx(),
    );
    assert!(!pane.gesture);
    assert!(!pane.graph.borrow().is_dragging());
}

/// D5: the right and middle buttons have no meaning in the flow.
#[tokio::test]
async fn right_and_middle_presses_pass() {
    let shell = Shell::new();
    let (mut pane, lines) = flowing(&shell).await;
    let (column, row) = cell(&lines, "plan");
    for button in [MouseButton::Right, MouseButton::Middle] {
        assert_eq!(
            pane.on_mouse(
                mouse(MouseEventKind::Down(button), column, row),
                &mut shell.ctx()
            ),
            Handled::Pass,
            "{button:?}"
        );
    }
    assert_eq!(pane.selected_step(), Some(ids::STEP_PRD));
}

/// Review L4: an event that changes nothing on screen — a wheel tick at the 2.0 clamp, a
/// drag after a press on a node (rataflow ignores it) — passes, so a motion flood costs no
/// redraw and keeps the status line; a pan drag and the click still consume.
#[tokio::test]
async fn an_event_that_changes_nothing_passes() {
    let shell = Shell::new();
    let (mut pane, lines) = flowing(&shell).await;
    let (column, row) = cell(&lines, "plan");
    let wheel = mouse(MouseEventKind::ScrollUp, column, row);
    while pane.graph.borrow().zoom() < 2.0 - 1e-9 {
        assert_eq!(pane.on_mouse(wheel, &mut shell.ctx()), Handled::Consumed);
    }
    assert_eq!(
        pane.on_mouse(wheel, &mut shell.ctx()),
        Handled::Pass,
        "the wheel at the clamp"
    );

    let (mut pane, lines) = flowing(&shell).await;
    let (column, row) = cell(&lines, "plan");
    pane.on_mouse(
        mouse(MouseEventKind::Down(MouseButton::Left), column, row),
        &mut shell.ctx(),
    );
    assert_eq!(
        pane.on_mouse(
            mouse(MouseEventKind::Drag(MouseButton::Left), column + 3, row + 1),
            &mut shell.ctx()
        ),
        Handled::Pass,
        "a drag from a node moves nothing"
    );
    assert_eq!(
        pane.on_mouse(
            mouse(MouseEventKind::Up(MouseButton::Left), column + 3, row + 1),
            &mut shell.ctx()
        ),
        Handled::Consumed,
        "and its release is still the click"
    );
    assert_eq!(pane.selected_step(), Some(ids::STEP_PLAN));

    let (mut pane, lines) = flowing(&shell).await;
    let (column, row) = blank_cell(&lines);
    pane.on_mouse(
        mouse(MouseEventKind::Down(MouseButton::Left), column, row),
        &mut shell.ctx(),
    );
    assert_eq!(
        pane.on_mouse(
            mouse(MouseEventKind::Drag(MouseButton::Left), column + 3, row + 1),
            &mut shell.ctx()
        ),
        Handled::Consumed,
        "a pan drag redraws"
    );
}

/// Review M1: a head line that comes and goes (here a `Waiting` frame's) moves the canvas
/// inside an unchanged pane, which is no resize: a pan that took the cursor node off screen
/// stays where the user put it (D7).
#[tokio::test]
async fn a_head_line_keeps_a_pan() {
    let shell = Shell::new();
    let (mut pane, drawn) = flowing(&shell).await;
    let (column, row) = blank_cell(&drawn);
    for (kind, row) in [
        (MouseEventKind::Down(MouseButton::Left), row),
        (MouseEventKind::Drag(MouseButton::Left), row - 10),
        (MouseEventKind::Up(MouseButton::Left), row - 10),
    ] {
        pane.on_mouse(mouse(kind, column, row), &mut shell.ctx());
    }
    let panned = lines(&pane, &shell);
    assert!(
        !panned.iter().any(|line| line.contains("prd")),
        "the pan took the cursor node off screen: {panned:#?}"
    );

    pane.on_reply(
        &StoreReply::RunStream(RunFrame {
            item: ids::HTUI_FEAT_1,
            run: Some(ids::RUN_1),
            kind: FrameKind::Waiting,
        }),
        &mut shell.ctx(),
    );
    let waiting = lines(&pane, &shell);
    assert!(
        waiting
            .iter()
            .any(|line| line.trim() == "waiting for the walk"),
        "{waiting:#?}"
    );
    assert!(
        !waiting.iter().any(|line| line.contains("prd")),
        "the head line revealed the cursor: {waiting:#?}"
    );
}

/// D5, D9: the wheel zooms the flow at the pointer, only over the canvas.
#[tokio::test]
async fn the_wheel_zooms_inside_the_canvas_only() {
    let shell = Shell::new();
    let (mut pane, lines) = flowing(&shell).await;
    let (column, row) = cell(&lines, "plan");
    assert_eq!(
        pane.on_mouse(
            mouse(MouseEventKind::ScrollUp, column, row),
            &mut shell.ctx()
        ),
        Handled::Consumed
    );
    assert!(pane.graph.borrow().zoom() > 1.0);
    assert_eq!(
        pane.on_mouse(mouse(MouseEventKind::ScrollUp, 0, 0), &mut shell.ctx()),
        Handled::Pass
    );
}

// -----------------------------------------------------------------------------------------
// What is on screen (verifier findings: the modal of an item with no run, the fold, the
// wrapped document).
// -----------------------------------------------------------------------------------------

/// `C` needs no run: an item that is done, failed or blocked with none closes out, and its
/// confirmation is drawn over the empty list rather than taking the keyboard unseen.
#[tokio::test]
async fn shift_c_on_an_item_with_no_run_shows_the_close_out() {
    let shell = Shell::new();
    let mut pane = RunsTab::new();
    pane.on_item_change(Some(ids::HTUI_ANA_2));
    pane.on_reply(&StoreReply::Runs(Vec::new()), &mut shell.ctx());
    pane.on_reply(
        &StoreReply::RunActions(Box::new(verdicts(
            ids::HTUI_ANA_2,
            &[],
            true,
            DocumentId::new(),
        ))),
        &mut shell.ctx(),
    );
    let _ = shell.emit.take();

    pane.on_key(shift('C'), &mut shell.ctx());
    assert!(pane.captures_input(), "the close-out is open");
    let drawn = lines(&pane, &shell);
    assert!(
        drawn
            .iter()
            .any(|line| line.trim() == "No runs for this item."),
        "{drawn:#?}"
    );
    assert_eq!(
        pane.key_hint(Keys::compiled(), &Theme::default())
            .map(|line| line.to_string())
            .as_deref(),
        Some("counting what the close-out writes\u{2026}"),
        "the counting stage is on the shell's hint row: {drawn:#?}"
    );

    pane.on_reply(
        &StoreReply::Orch(OrchReply::CloseOutPreview(Box::new(preview()))),
        &mut shell.ctx(),
    );
    let drawn = lines(&pane, &shell);
    assert!(
        drawn
            .iter()
            .any(|line| line.contains("close FEAT-1 as done \u{b7}")),
        "the warning is on screen, in its modal: {drawn:#?}"
    );
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    let drawn = lines(&pane, &shell);
    assert!(
        drawn
            .iter()
            .any(|line| line.contains("type FEAT-1 to close it:")),
        "the typed stage is on screen: {drawn:#?}"
    );
}

/// A run with more steps than the pane has rows: the cursor is followed below the fold, the
/// header stays on top, and a modal's footer does not cover the step it is about.
#[tokio::test]
async fn the_cursor_is_followed_below_the_fold() {
    let shell = Shell::new();
    let mut run = feat_1_runs().await.remove(0);
    let base = run.steps[0].clone();
    run.steps = (0..12)
        .map(|position| RunStepSummary {
            id: StepId::new(),
            position,
            attempt: 1,
            fanout_index: 0,
            phase_name: format!("phase {position}"),
            ..base.clone()
        })
        .collect();
    let mut pane = RunsTab::new();
    pane.on_item_change(Some(ids::HTUI_FEAT_1));
    pane.on_reply(&StoreReply::Runs(vec![run.clone()]), &mut shell.ctx());
    pane.on_reply(
        &StoreReply::RunActions(Box::new(verdicts(
            ids::HTUI_FEAT_1,
            std::slice::from_ref(&run),
            true,
            DocumentId::new(),
        ))),
        &mut shell.ctx(),
    );
    let _ = shell.emit.take();

    /// The drawn row the cursor is on.
    fn cursor_row(drawn: &[String]) -> Option<&String> {
        drawn.iter().find(|line| line.starts_with(CURSOR))
    }

    for _ in 0..11 {
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    }
    assert_eq!(pane.selected_step(), Some(run.steps[11].id));
    let drawn = lines(&pane, &shell);
    assert!(drawn[0].starts_with("kind"), "the header stays: {drawn:#?}");
    assert!(
        cursor_row(&drawn).is_some_and(|line| line.contains("phase 11")),
        "the last step is on screen with the cursor on it: {drawn:#?}"
    );

    pane.on_key(key(KeyCode::Char('x')), &mut shell.ctx());
    let drawn = lines(&pane, &shell);
    assert!(
        drawn.iter().any(|line| line == "reject with a note:"),
        "{drawn:#?}"
    );
    assert!(
        cursor_row(&drawn).is_some_and(|line| line.contains("phase 11")),
        "the note's footer does not cover the step it rejects: {drawn:#?}"
    );
    pane.on_key(key(KeyCode::Esc), &mut shell.ctx());

    for _ in 0..11 {
        pane.on_key(key(KeyCode::Char('K')), &mut shell.ctx());
    }
    let drawn = lines(&pane, &shell);
    assert!(
        cursor_row(&drawn).is_some_and(|line| line.contains("phase 0 ")),
        "and back up to the first: {drawn:#?}"
    );
}

/// D173: a document of long paragraphs wraps into more rows than it has lines, and its last
/// row is still reachable.
#[tokio::test]
async fn a_wrapped_document_scrolls_to_its_last_row() {
    let shell = Shell::new();
    let (mut pane, id) = driven(&shell, true).await;
    pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('o')), &mut shell.ctx());
    let body = (0..10)
        .map(|line| {
            (0..40)
                .map(|word| format!("w{line}x{word}"))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n");
    pane.on_reply(
        &StoreReply::Document(Box::new(Some(document(id, &body)))),
        &mut shell.ctx(),
    );
    let _ = shell.emit.take();
    let _ = lines(&pane, &shell);

    for _ in 0..50 {
        pane.on_key(key(KeyCode::PageDown), &mut shell.ctx());
    }
    let drawn = lines(&pane, &shell);
    assert!(
        drawn[0].contains("w9x39"),
        "`PageDown` stops with the last row on top: {drawn:#?}"
    );
    pane.on_key(key(KeyCode::Char('k')), &mut shell.ctx());
    let drawn = lines(&pane, &shell);
    assert!(
        drawn[1].contains("w9x39"),
        "and `k` walks back one row: {drawn:#?}"
    );
}
