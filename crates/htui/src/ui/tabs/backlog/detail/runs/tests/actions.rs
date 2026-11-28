//! The `actions` topic of `tests`.
#![cfg(test)]

use super::*;

#[tokio::test]
async fn a_approves_a_parked_step() {
    let (pane, action, _) = allowed_emit(key(KeyCode::Char('a')), 1).await;
    assert_eq!(
        sent_command(&action),
        Some(&Command::AnswerGate {
            run: pane.runs[0].id,
            step: ids::STEP_PLAN,
            answer: GateAnswer::Approved,
        })
    );
    assert_refused(key(KeyCode::Char('a')), "approve").await;
}

#[tokio::test]
async fn r_retries() {
    let (pane, action, _) = allowed_emit(key(KeyCode::Char('r')), 0).await;
    assert_eq!(
        sent_command(&action),
        Some(&Command::RetryStep {
            run: pane.runs[0].id,
            step: ids::STEP_PRD,
        })
    );
    assert_refused(key(KeyCode::Char('r')), "retry").await;
}

/// `p` names the step and nothing else: the shell asks for the promotion from the Chat tab
/// (D165), so its replies land where the chat opens.
#[tokio::test]
async fn p_emits_promote() {
    let (pane, action, _) = allowed_emit(key(KeyCode::Char('p')), 2).await;
    assert!(
        matches!(action, Action::Promote { run, step }
            if run == pane.runs[0].id && step == pane.runs[0].steps[2].id),
        "{action:?}"
    );
    assert_refused(key(KeyCode::Char('p')), "promote").await;
}

#[tokio::test]
async fn s_selects_a_candidate() {
    let (pane, action, _) = allowed_emit(key(KeyCode::Char('s')), 3).await;
    let step = &pane.runs[0].steps[3];
    assert_eq!(
        sent_command(&action),
        Some(&Command::SelectFanout {
            run: pane.runs[0].id,
            position: step.position,
            attempt: step.attempt,
            winner: step.id,
        })
    );
    assert_refused(key(KeyCode::Char('s')), "select").await;
}

#[tokio::test]
async fn u_unblocks() {
    let (_, action, _) = allowed_emit(key(KeyCode::Char('u')), 0).await;
    assert_eq!(
        sent_command(&action),
        Some(&Command::Unblock {
            item: ids::HTUI_FEAT_1
        })
    );
    assert_refused(key(KeyCode::Char('u')), "unblock").await;
}

/// `chat_live` is sent `false`: only the worker knows, and it overwrites it (D185).
#[tokio::test]
async fn shift_a_accepts_the_artifact() {
    let (pane, action, _) = allowed_emit(shift('A'), 1).await;
    assert_eq!(
        sent_command(&action),
        Some(&Command::AcceptArtifact {
            run: pane.runs[0].id,
            step: ids::STEP_PLAN,
            chat_live: false,
        })
    );
    assert_refused(shift('A'), "accept").await;
}

#[tokio::test]
async fn shift_r_starts_a_run() {
    let (_, action, _) = allowed_emit(shift('R'), 0).await;
    assert_eq!(
        sent_command(&action),
        Some(&Command::StartRun {
            item: ids::HTUI_FEAT_1,
            mode: RunMode::Manual,
            repo_scope: None,
            // MOD-125 D3: the run is recorded under the scope it was started from.
            workspace: Some(ids::WORKSPACE_PLATFORM),
            on: None,
        })
    );
    assert_refused(shift('R'), "run").await;
}

/// R-25: the run under the cursor, whichever of its steps the cursor is on.
#[tokio::test]
async fn t_retries_the_cleanup() {
    let (pane, action, _) = allowed_emit(shift('T'), 2).await;
    assert!(
        matches!(&action, Action::Store(StoreRequest::Orch(OrchRequest::Cleanup { run }))
            if *run == pane.runs[0].id),
        "{action:?}"
    );
    assert_refused(shift('T'), "cleanup").await;
}

/// D173: `o` reads the document and shows it over the pane, read-only: every action key is
/// swallowed, `j` scrolls and `Esc` goes back to the list.
#[tokio::test]
async fn o_opens_the_artifact_read_only() {
    let shell = Shell::new();
    let (mut pane, id) = driven(&shell, true).await;
    pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    assert_eq!(
        pane.on_key(key(KeyCode::Char('o')), &mut shell.ctx()),
        Handled::Consumed
    );
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(), [Action::Store(StoreRequest::Document(asked))] if *asked == id),
        "`o` reads the verdict's document: {emitted:?}"
    );
    assert!(pane.captures_input(), "the view takes the keyboard");

    let body = (1..=40)
        .map(|line| format!("line {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    pane.on_reply(
        &StoreReply::Document(Box::new(Some(document(id, &body)))),
        &mut shell.ctx(),
    );
    let drawn = lines(&pane, &shell);
    assert_eq!(drawn[0], "plan v2 · Plan: TUI scaffold");
    assert_eq!(drawn[1], "line 1");

    for pressed in ['a', 'x', 'q', 'R', 'C', '1'] {
        assert_eq!(
            pane.on_key(key(KeyCode::Char(pressed)), &mut shell.ctx()),
            Handled::Consumed,
            "`{pressed}` is swallowed"
        );
    }
    assert!(shell.emit.is_empty(), "read-only: nothing was sent");
    pane.on_key(key(KeyCode::Char('j')), &mut shell.ctx());
    assert_eq!(lines(&pane, &shell)[0], "line 1", "`j` scrolls the body");
    assert_eq!(
        pane.on_key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &mut shell.ctx()
        ),
        Handled::Pass,
        "a `CONTROL` chord still reaches the shell"
    );

    pane.on_key(key(KeyCode::Esc), &mut shell.ctx());
    assert!(!pane.captures_input(), "`Esc` closes the view");
    assert!(lines(&pane, &shell)[0].starts_with("kind"));

    pane.on_key(key(KeyCode::Char('o')), &mut shell.ctx());
    let _ = shell.emit.take();
    pane.on_reply(&StoreReply::Document(Box::new(None)), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(), [Action::Error(sentence)] if sentence == NOT_ON_BOX),
        "{emitted:?}"
    );
    assert!(
        !pane.captures_input(),
        "a document this box lacks closes the view"
    );

    assert_refused(key(KeyCode::Char('o')), "open").await;
}

/// Before the verdicts arrive a key says so and sends nothing; a step key needs a step.
#[tokio::test]
async fn an_action_key_needs_its_verdicts_and_its_entry() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    let _ = shell.emit.take();
    pane.on_key(key(KeyCode::Char('a')), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(), [Action::Error(sentence)] if sentence == NOT_LOADED),
        "{emitted:?}"
    );

    // A run with no step yet is an entry of its own (D198): run keys act on it, step keys
    // say there is no step.
    let mut run = feat_1_runs().await.remove(0);
    run.steps.clear();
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
    assert_eq!(pane.selected_step(), None);
    pane.on_key(key(KeyCode::Char('a')), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(), [Action::Error(sentence)] if sentence == NO_STEP),
        "{emitted:?}"
    );
    pane.on_key(shift('T'), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(), [Action::Store(StoreRequest::Orch(OrchRequest::Cleanup { run: id }))] if *id == run.id),
        "{emitted:?}"
    );

    // With no item there is nothing to act on, and the key is not this pane's.
    pane.on_item_change(None);
    assert_eq!(
        pane.on_key(key(KeyCode::Char('a')), &mut shell.ctx()),
        Handled::Pass
    );
}

/// M4 OQ-4's human path: a slot parked for selection lists its candidates and the judge, and
/// `s` on a candidate names it the winner.
#[tokio::test]
async fn a_parked_fanout_shows_its_candidates_and_s_picks_one() {
    let shell = Shell::new();
    let mut run = feat_1_runs().await.remove(0);
    run.status = RunStatus::AwaitingApproval;
    let base = run.steps[1].clone();
    run.steps = [0, 1, -1]
        .into_iter()
        .map(|fanout_index| RunStepSummary {
            id: StepId::new(),
            position: 1,
            attempt: 1,
            fanout_index,
            status: StepStatus::AwaitingApproval,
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

    let drawn = lines(&pane, &shell);
    for slot in ["candidate 1", "candidate 2", "judge"] {
        assert!(
            drawn.iter().any(|line| line.contains(slot)),
            "`{slot}` is listed: {drawn:#?}"
        );
    }

    pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('s')), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert_eq!(
        emitted.iter().filter_map(sent_command).collect::<Vec<_>>(),
        [&Command::SelectFanout {
            run: run.id,
            position: 1,
            attempt: 1,
            winner: run.steps[1].id,
        }]
    );
}

#[tokio::test]
async fn x_asks_for_a_note_then_rejects() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    assert_eq!(
        pane.on_key(key(KeyCode::Char('x')), &mut shell.ctx()),
        Handled::Consumed
    );
    assert!(shell.emit.is_empty(), "`x` only opens the note");
    assert!(pane.captures_input());

    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(), [Action::Error(sentence)] if sentence == NOTE_NEEDED),
        "{emitted:?}"
    );
    assert!(pane.captures_input(), "the note stays open");

    type_text(&mut pane, &shell, "  needs work: check jkl  ");
    assert_eq!(
        footer(&pane)[1],
        "  needs work: check jkl",
        "the note is on screen"
    );
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert_eq!(
        emitted.iter().filter_map(sent_command).collect::<Vec<_>>(),
        [&Command::AnswerGate {
            run: pane.runs[0].id,
            step: ids::STEP_PLAN,
            answer: GateAnswer::Rejected {
                note: "needs work: check jkl".to_owned()
            },
        }],
        "the trimmed note: {emitted:?}"
    );
    assert!(!pane.captures_input(), "and back to the list");

    pane.on_key(key(KeyCode::Char('x')), &mut shell.ctx());
    type_text(&mut pane, &shell, "never mind");
    pane.on_key(key(KeyCode::Esc), &mut shell.ctx());
    assert!(!pane.captures_input(), "`Esc` drops the note");
    assert!(shell.emit.is_empty(), "and sends nothing");

    assert_refused(key(KeyCode::Char('x')), "reject").await;
}

#[tokio::test]
async fn c_asks_then_cancels() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    let run = pane.runs[0].id;
    pane.on_key(key(KeyCode::Char('c')), &mut shell.ctx());
    assert!(shell.emit.is_empty(), "`c` only asks");
    assert_eq!(
        footer(&pane),
        ["cancel this run?", "y cancel it · n keep it"]
    );
    // T5 repair: the question answers only yes or no, so its `?` box lists no choice keys.
    assert_eq!(pane.stack(), views::RUNS_CANCEL);
    assert!(
        Keys::compiled()
            .help_lines(pane.stack(), |_| false)
            .iter()
            .all(|line| line.heading != "Choice")
    );

    for swallowed in ['q', 'j', 'x', '1'] {
        assert_eq!(
            pane.on_key(key(KeyCode::Char(swallowed)), &mut shell.ctx()),
            Handled::Consumed
        );
    }
    assert!(
        shell.emit.is_empty() && pane.captures_input(),
        "anything else is swallowed"
    );

    pane.on_key(key(KeyCode::Char('n')), &mut shell.ctx());
    assert!(
        !pane.captures_input() && shell.emit.is_empty(),
        "`n` keeps the run"
    );

    pane.on_key(key(KeyCode::Char('c')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert_eq!(
        emitted.iter().filter_map(sent_command).collect::<Vec<_>>(),
        [&Command::CancelRun { run }]
    );
    assert!(!pane.captures_input());

    assert_refused(key(KeyCode::Char('c')), "cancel").await;
}

#[tokio::test]
async fn shift_c_counts_then_asks_for_the_key() {
    let shell = Shell::new();
    let mut pane = warned(&shell).await;
    assert_eq!(
        footer(&pane),
        [
            "close FEAT-1 as done · 1 run · 3 commit rows · summary v2",
            "resolution: done (proposed)",
            "integration: nothing to land",
            "←/→ resolution · y next · n cancel"
        ]
    );
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    assert_eq!(
        footer(&pane),
        [
            "close FEAT-1 as done · 1 run · 3 commit rows · summary v2",
            "type FEAT-1 to close it:",
            "",
            "Enter close · Esc cancel"
        ]
    );
    assert!(
        shell.emit.is_empty(),
        "nothing is written before the key is typed"
    );

    // `Esc`/`n` leave at the first two stages.
    let mut pane = warned(&shell).await;
    pane.on_key(key(KeyCode::Char('n')), &mut shell.ctx());
    assert!(!pane.captures_input());
    pane.on_key(shift('C'), &mut shell.ctx());
    pane.on_key(key(KeyCode::Esc), &mut shell.ctx());
    assert!(!pane.captures_input(), "`Esc` while counting leaves too");
    let _ = shell.emit.take();

    // A refused preview (a run went live meanwhile) closes the counting stage.
    pane.on_key(shift('C'), &mut shell.ctx());
    pane.on_reply(
        &StoreReply::Failed {
            request: CLOSE_OUT_PREVIEW,
            message: "run is live".to_owned(),
        },
        &mut shell.ctx(),
    );
    assert!(!pane.captures_input());

    assert_refused(shift('C'), "close_out").await;
}

/// MOD-38 PRD D2: the first confirmation names the resolution the item closes as, and the
/// typed key sends that resolution: an `open` item with no finished run closes as
/// `withdrawn` (plan D6, MOD-144).
#[tokio::test]
async fn the_close_out_warn_names_the_resolution() {
    let shell = Shell::new();
    let unfinished = preview_at(Status::Open, false);
    assert_eq!(unfinished.resolution, Resolution::Withdrawn);
    let mut pane = warned_with(&shell, unfinished).await;
    assert_eq!(
        footer(&pane)[0],
        "close FEAT-1 as withdrawn · 1 run · 3 commit rows · summary v2"
    );

    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    type_text(&mut pane, &shell, "FEAT-1");
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert_eq!(
        emitted.iter().filter_map(sent_command).collect::<Vec<_>>(),
        [&Command::CloseOut {
            item: ids::HTUI_FEAT_1,
            resolution: Resolution::Withdrawn,
            names: None,
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        }]
    );
}

/// `presses` of `code` at the warning, each consumed: the resolutions picked, in order.
fn walk(pane: &mut RunsTab, shell: &Shell, code: KeyCode, presses: usize) -> Vec<Resolution> {
    (0..presses)
        .map(|_| {
            assert_eq!(pane.on_key(key(code), &mut shell.ctx()), Handled::Consumed);
            picked(pane)
        })
        .collect()
}

/// MOD-39 plan P13: `→` on a finished `open` item walks every resolution in declaration
/// order and wraps; nothing is sent while picking.
#[tokio::test]
async fn right_on_a_finished_preview_walks_all_six_resolutions() {
    let shell = Shell::new();
    let mut pane = warned(&shell).await;
    assert_eq!(picked(&pane), Resolution::Done);
    assert_eq!(
        walk(&mut pane, &shell, KeyCode::Right, 6),
        [
            Resolution::Concluded,
            Resolution::Rejected,
            Resolution::Withdrawn,
            Resolution::Superseded,
            Resolution::Duplicate,
            Resolution::Done,
        ]
    );
    assert!(shell.emit.is_empty(), "picking sends nothing");
    assert!(pane.captures_input(), "and stays at the warning");
}

/// MOD-39 plan P13: `←` and `h` walk back, wrapping from the first resolution to the last.
#[tokio::test]
async fn left_walks_back_and_wraps() {
    let shell = Shell::new();
    let mut pane = warned(&shell).await;
    assert_eq!(
        walk(&mut pane, &shell, KeyCode::Left, 1),
        [Resolution::Duplicate]
    );
    assert_eq!(
        walk(&mut pane, &shell, KeyCode::Char('h'), 1),
        [Resolution::Superseded]
    );
    assert_eq!(
        walk(&mut pane, &shell, KeyCode::Char('l'), 2),
        [Resolution::Duplicate, Resolution::Done]
    );
}

/// ANA-11 §4.2: a `blocked` item cannot close as `done` or `concluded`, so the picker offers
/// the four others, starting on `withdrawn`.
#[tokio::test]
async fn a_blocked_preview_offers_the_four_non_success_resolutions() {
    let shell = Shell::new();
    let blocked = preview_at(Status::Blocked, false);
    assert_eq!(blocked.resolution, Resolution::Withdrawn);
    let mut pane = warned_with(&shell, blocked.clone()).await;
    assert_eq!(
        walk(&mut pane, &shell, KeyCode::Char('l'), 4),
        [
            Resolution::Superseded,
            Resolution::Duplicate,
            Resolution::Rejected,
            Resolution::Withdrawn,
        ]
    );
    assert_eq!(
        resolutions(&blocked),
        [
            Resolution::Rejected,
            Resolution::Withdrawn,
            Resolution::Superseded,
            Resolution::Duplicate,
        ]
    );
}

/// MOD-144 PD18: a `blocked` item whose latest graph run finished still cannot close as
/// `done` or `concluded` (it is unblocked first), so the picker offers the same four and
/// starts on `withdrawn`.
#[tokio::test]
async fn a_blocked_finished_preview_offers_the_four_non_done() {
    let blocked = preview_at(Status::Blocked, true);
    assert_eq!(
        blocked.resolution,
        Resolution::default_for(Status::Blocked, Some(""))
    );
    assert_eq!(blocked.resolution, Resolution::Withdrawn);
    let unfinished = preview_at(Status::Blocked, false);
    assert_eq!(resolutions(&blocked), resolutions(&unfinished));
    assert!(
        !resolutions(&blocked).contains(&Resolution::Done)
            && !resolutions(&blocked).contains(&Resolution::Concluded),
        "{:?}",
        resolutions(&blocked)
    );
    let done = Preview {
        resolution: Resolution::Done,
        ..blocked.clone()
    };
    assert_eq!(cycle(&done, true), Resolution::Rejected);

    let shell = Shell::new();
    let mut pane = warned_with(&shell, blocked).await;
    assert_eq!(picked(&pane), Resolution::Withdrawn);
    assert_eq!(
        walk(&mut pane, &shell, KeyCode::Char('l'), 4),
        [
            Resolution::Superseded,
            Resolution::Duplicate,
            Resolution::Rejected,
            Resolution::Withdrawn,
        ]
    );
}

/// MOD-39 plan P13, MOD-144: an `open` item with no finished run is closable; its picker
/// starts on `withdrawn` and offers the same four as `blocked`. A `closed` item has none. A
/// resolution that is not legal steps to the first legal one.
#[tokio::test]
async fn an_open_preview_starts_on_withdrawn() {
    assert_eq!(
        Resolution::default_for(Status::Open, None),
        Resolution::Withdrawn
    );
    let open = preview_at(Status::Open, false);
    assert_eq!(open.resolution, Resolution::Withdrawn);
    let blocked = preview_at(Status::Blocked, false);
    let closed = preview_at(Status::Closed, false);
    assert_eq!(resolutions(&open), resolutions(&blocked));
    assert!(resolutions(&closed).is_empty());
    let done = Preview {
        resolution: Resolution::Done,
        ..open.clone()
    };
    assert_eq!(cycle(&done, true), Resolution::Rejected);
    assert_eq!(cycle(&done, false), Resolution::Rejected);

    let shell = Shell::new();
    let mut pane = warned_with(&shell, open).await;
    assert_eq!(picked(&pane), Resolution::Withdrawn);
    assert_eq!(
        walk(&mut pane, &shell, KeyCode::Left, 4),
        [
            Resolution::Rejected,
            Resolution::Duplicate,
            Resolution::Superseded,
            Resolution::Withdrawn,
        ]
    );
}

/// MOD-39 plan P13: the typed key sends the resolution picked, not the one the preview
/// started on.
#[tokio::test]
async fn the_chosen_resolution_is_what_close_out_sends() {
    let shell = Shell::new();
    let mut pane = warned(&shell).await;
    walk(&mut pane, &shell, KeyCode::Char('l'), 2);
    assert_eq!(picked(&pane), Resolution::Rejected);

    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    type_text(&mut pane, &shell, "FEAT-1");
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert_eq!(
        emitted.iter().filter_map(sent_command).collect::<Vec<_>>(),
        [&Command::CloseOut {
            item: ids::HTUI_FEAT_1,
            resolution: Resolution::Rejected,
            names: None,
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        }]
    );
}

/// MOD-150 M2 D8: `duplicate` with no live canonical asks for the item it duplicates before
/// the typed key; the summary then names it, and the close-out sends it.
#[tokio::test]
async fn a_duplicate_with_no_canonical_asks_for_it() {
    let shell = Shell::new();
    let mut pane = warned(&shell).await;
    walk(&mut pane, &shell, KeyCode::Left, 1);
    assert_eq!(picked(&pane), Resolution::Duplicate);

    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    assert!(
        matches!(&pane.mode, Mode::CloseOut(CloseOutStage::Naming { .. })),
        "{:?}",
        pane.mode
    );
    assert_eq!(
        footer(&pane),
        [
            "close FEAT-1 as duplicate · 1 run · 3 commit rows · summary v2",
            "duplicate of which item? type its key:",
            "",
            "Enter next · Esc cancel",
        ]
    );
    type_text(&mut pane, &shell, "FIX-17");
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    assert!(shell.emit.is_empty(), "naming sends nothing");
    assert_eq!(
        footer(&pane),
        [
            "close FEAT-1 as duplicate · 1 run · 3 commit rows · summary v2 · duplicate of \
                 FIX-17",
            "type FEAT-1 to close it:",
            "",
            "Enter close · Esc cancel",
        ]
    );
    type_text(&mut pane, &shell, "FEAT-1");
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert_eq!(
        emitted.iter().filter_map(sent_command).collect::<Vec<_>>(),
        [&Command::CloseOut {
            item: ids::HTUI_FEAT_1,
            resolution: Resolution::Duplicate,
            names: Some("FIX-17".to_owned()),
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        }]
    );
}

/// MOD-150 M2 D8: a live canonical stands, so `y` goes straight to the typed key, the
/// summary names the canonical, and the close-out names nothing.
#[tokio::test]
async fn a_standing_canonical_skips_the_naming() {
    let shell = Shell::new();
    let standing = Preview {
        resolution: Resolution::Duplicate,
        duplicate_of: Some("FIX-17".to_owned()),
        ..preview()
    };
    let mut pane = warned_with(&shell, standing).await;
    assert_eq!(
        footer(&pane)[0],
        "close FEAT-1 as duplicate · 1 run · 3 commit rows · summary v2 · duplicate of FIX-17"
    );
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    assert!(
        matches!(&pane.mode, Mode::CloseOut(CloseOutStage::Typed { .. })),
        "{:?}",
        pane.mode
    );
    type_text(&mut pane, &shell, "FEAT-1");
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert_eq!(
        emitted.iter().filter_map(sent_command).collect::<Vec<_>>(),
        [&Command::CloseOut {
            item: ids::HTUI_FEAT_1,
            resolution: Resolution::Duplicate,
            names: None,
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        }]
    );
}

/// MOD-150 M2 D8: an empty name is refused on the status line and the question stays; `Esc`
/// leaves the close-out.
#[tokio::test]
async fn the_naming_refuses_an_empty_key_and_esc_leaves() {
    let shell = Shell::new();
    let mut pane = warned(&shell).await;
    walk(&mut pane, &shell, KeyCode::Left, 1);
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());

    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(), [Action::Error(sentence)] if sentence == NAME_NEEDED),
        "{emitted:?}"
    );
    assert!(
        matches!(&pane.mode, Mode::CloseOut(CloseOutStage::Naming { .. })),
        "{:?}",
        pane.mode
    );

    type_text(&mut pane, &shell, "FIX");
    assert_eq!(
        pane.on_key(key(KeyCode::Esc), &mut shell.ctx()),
        Handled::Consumed
    );
    assert!(matches!(pane.mode, Mode::Browse), "{:?}", pane.mode);
    assert!(shell.emit.is_empty(), "nothing is sent");
}

/// MOD-150 M2 D8: `superseded` asks for its supersessor the same way when none stands, and
/// names the standing ones, sorted as the preview has them, when they do.
#[tokio::test]
async fn a_superseded_close_out_asks_for_or_names_its_supersessor() {
    let shell = Shell::new();
    let mut pane = warned(&shell).await;
    walk(&mut pane, &shell, KeyCode::Left, 2);
    assert_eq!(picked(&pane), Resolution::Superseded);
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    assert_eq!(footer(&pane)[1], "superseded by which item? type its key:");
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    assert!(
        matches!(shell.emit.take().as_slice(), [Action::Error(sentence)] if sentence == NAME_NEEDED)
    );
    type_text(&mut pane, &shell, "agy:FIX-1");
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    assert!(footer(&pane)[0].ends_with(" · superseded by agy:FIX-1"));
    type_text(&mut pane, &shell, "FEAT-1");
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    assert_eq!(
        shell
            .emit
            .take()
            .iter()
            .filter_map(sent_command)
            .collect::<Vec<_>>(),
        [&Command::CloseOut {
            item: ids::HTUI_FEAT_1,
            resolution: Resolution::Superseded,
            names: Some("agy:FIX-1".to_owned()),
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        }]
    );

    let standing = Preview {
        resolution: Resolution::Superseded,
        superseded_by: vec!["FIX-2".to_owned(), "agy:FIX-1".to_owned()],
        ..preview()
    };
    let mut pane = warned_with(&shell, standing).await;
    assert!(
        footer(&pane)[0].ends_with(" · superseded by FIX-2, agy:FIX-1"),
        "{:?}",
        footer(&pane)
    );
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    assert!(
        matches!(&pane.mode, Mode::CloseOut(CloseOutStage::Typed { .. })),
        "{:?}",
        pane.mode
    );
    type_text(&mut pane, &shell, "FEAT-1");
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    assert_eq!(
        shell
            .emit
            .take()
            .iter()
            .filter_map(sent_command)
            .collect::<Vec<_>>(),
        [&Command::CloseOut {
            item: ids::HTUI_FEAT_1,
            resolution: Resolution::Superseded,
            names: None,
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        }]
    );
}

/// MOD-150 M2 D8: the naming field takes a paste, as the typed key's does.
#[tokio::test]
async fn the_naming_field_takes_a_paste() {
    let shell = Shell::new();
    let mut pane = warned(&shell).await;
    walk(&mut pane, &shell, KeyCode::Left, 1);
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    assert_eq!(pane.on_paste("FIX-17", &mut shell.ctx()), Handled::Consumed);
    assert_eq!(footer(&pane)[2], "FIX-17");
}

/// MOD-39 plan P13: the warning names the picker in its hint and the picked resolution in its
/// title line.
#[tokio::test]
async fn the_warn_footer_names_the_picker() {
    let shell = Shell::new();
    let mut pane = warned(&shell).await;
    assert!(
        footer(&pane)[3].contains("←/→ resolution"),
        "{:?}",
        footer(&pane)
    );
    walk(&mut pane, &shell, KeyCode::Right, 2);
    assert_eq!(
        footer(&pane),
        [
            "close FEAT-1 as rejected · 1 run · 3 commit rows · summary v2",
            "resolution: rejected",
            "integration: nothing to land",
            "←/→ resolution · y next · n cancel"
        ]
    );
}

/// [`preview`] with one suspect citation: `R-ENT-1` addresses, stamped at v1, now at v2.
fn cited() -> Preview {
    checklist::tests::preview_of(checklist::tests::checklist_of(
        Status::Open,
        true,
        vec![checklist::tests::suspect(
            "R-ENT-1",
            htui_core::model::CitationKind::Addresses,
            1,
            2,
        )],
        Vec::new(),
        Vec::new(),
    ))
}

/// MOD-135 M2 D5: `j` to the citation, Space to re-confirm it, `y`, the key and `Enter`: the
/// close-out carries the re-confirmation at the version the checklist showed, and the typed
/// stage's summary counts it.
#[tokio::test]
async fn the_typed_key_sends_the_accepted_reconfirmations() {
    let shell = Shell::new();
    let preview = cited();
    let requirement = preview.checklist.suspect[0].requirement.id;
    let mut pane = warned_with(&shell, preview).await;
    for code in [KeyCode::Char('j'), KeyCode::Char(' ')] {
        assert_eq!(pane.on_key(key(code), &mut shell.ctx()), Handled::Consumed);
    }
    assert_eq!(
        footer(&pane)[4],
        "R-ENT-1 addresses v1\u{2192}v2: re-confirm",
        "{:?}",
        footer(&pane)
    );
    assert_eq!(
        picked(&pane),
        Resolution::Done,
        "the citation row leaves the pick"
    );
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    assert_eq!(
        footer(&pane)[0],
        "close FEAT-1 as done \u{b7} 1 run \u{b7} 3 commit rows \u{b7} summary v2 \u{b7} \
             re-confirms 1 citation"
    );
    type_text(&mut pane, &shell, "FEAT-1");
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert_eq!(
        emitted.iter().filter_map(sent_command).collect::<Vec<_>>(),
        [&Command::CloseOut {
            item: ids::HTUI_FEAT_1,
            resolution: Resolution::Done,
            names: None,
            reconfirm: vec![htui_core::model::AcceptedReconfirm {
                requirement,
                kind: htui_core::model::CitationKind::Addresses,
                version: 2,
            }],
            follow_ups: Vec::new(),
        }]
    );

    // Left on `leave`, the citation is not sent, and the summary reads as before.
    let mut pane = warned_with(&shell, cited()).await;
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    assert_eq!(
        footer(&pane)[0],
        "close FEAT-1 as done \u{b7} 1 run \u{b7} 3 commit rows \u{b7} summary v2"
    );
    type_text(&mut pane, &shell, "FEAT-1");
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    assert!(
        matches!(
            shell.emit.take().iter().filter_map(sent_command).collect::<Vec<_>>().as_slice(),
            [Command::CloseOut { reconfirm, .. }] if reconfirm.is_empty()
        ),
        "nothing is re-confirmed unless pressed (R-ID-6)"
    );
}

/// MOD-135 M3 D8: `j` to the follow-up, Space to accept it, `y`, the key and `Enter`: the
/// close-out carries the draft, and the typed stage's summary counts it.
#[tokio::test]
async fn the_typed_key_sends_the_accepted_follow_ups() {
    let shell = Shell::new();
    let follow_up = checklist::tests::follow_up(7, "Retry the landing", Some("FEAT"));
    let draft = follow_up.draft.id;
    let preview = Preview {
        follow_ups: vec![follow_up],
        ..preview()
    };
    let mut pane = warned_with(&shell, preview).await;
    for code in [KeyCode::Char('j'), KeyCode::Char(' ')] {
        assert_eq!(pane.on_key(key(code), &mut shell.ctx()), Handled::Consumed);
    }
    let shown = footer(&pane);
    assert!(
        shown
            .iter()
            .any(|line| line == "draft:7: accept \u{b7} htui \u{b7} FEAT \u{b7} Retry the landing"),
        "{shown:?}"
    );
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    assert!(
        footer(&pane)[0].ends_with("summary v2 \u{b7} creates 1 follow-up"),
        "{:?}",
        footer(&pane)
    );
    type_text(&mut pane, &shell, "FEAT-1");
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    assert_eq!(
        shell
            .emit
            .take()
            .iter()
            .filter_map(sent_command)
            .collect::<Vec<_>>(),
        [&Command::CloseOut {
            item: ids::HTUI_FEAT_1,
            resolution: Resolution::Done,
            names: None,
            reconfirm: Vec::new(),
            follow_ups: vec![draft],
        }]
    );
}

/// MOD-135 M2 D7: the hook opens the close-out with no `RunActions` loaded: it asks for the
/// preview and counts, and the engine's guard is what answers.
#[tokio::test]
async fn the_close_out_hook_opens_the_checklist_without_a_verdict() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    let _ = shell.emit.take();
    assert!(pane.actions.is_none(), "no verdict has arrived");
    pane.close_out(&shell.ctx());
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(),
            [Action::Store(StoreRequest::Orch(OrchRequest::CloseOutPreview { item }))]
                if *item == ids::HTUI_FEAT_1),
        "{emitted:?}"
    );
    assert_eq!(pane.stack(), views::RUNS_COUNTING);
    pane.on_reply(
        &StoreReply::Orch(OrchReply::CloseOutPreview(Box::new(cited()))),
        &mut shell.ctx(),
    );
    assert_eq!(pane.stack(), views::RUNS_CONFIRM, "the checklist is up");

    // A second ask while a close-out is up changes nothing.
    let _ = shell.emit.take();
    pane.close_out(&shell.ctx());
    assert!(shell.emit.is_empty());
    assert_eq!(pane.stack(), views::RUNS_CONFIRM);

    // With no item there is nothing to close.
    let mut empty = RunsTab::new();
    empty.close_out(&shell.ctx());
    assert!(shell.emit.is_empty() && !empty.captures_input());
}

/// MOD-135 R1b F2: the hook over an already-selected item leaves a transient mode (the
/// artifact view, the run-on picker while it loads or picks, the cancel and collect questions)
/// and opens the checklist, as a fresh reveal does.
#[tokio::test]
async fn the_close_out_hook_leaves_a_transient_mode_for_the_checklist() {
    let shell = Shell::new();
    let picker = || Picker::new(None, None, &run_on_choices(&[])).expect("the fixture lists boxes");
    let transient: Vec<(&str, Mode)> = vec![
        (
            "artifact",
            Mode::Artifact {
                id: DocumentId::default(),
                doc: None,
                scroll: Scroll::default(),
                width: Cell::new(0),
            },
        ),
        (
            "run-on loading",
            Mode::RunOn(RunOnStage::Loading { offer: None }),
        ),
        ("run-on picking", Mode::RunOn(RunOnStage::Picking(picker()))),
        ("cancel question", Mode::ConfirmCancel { run: ids::RUN_1 }),
        (
            "collect question",
            Mode::ConfirmCollect {
                run: ids::RUN_1,
                ask: CollectAsk::default(),
            },
        ),
    ];
    for (name, mode) in transient {
        let mut pane = pane(&shell).await;
        pane.mode = mode;
        pane.close_out(&shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(),
                [Action::Store(StoreRequest::Orch(OrchRequest::CloseOutPreview { item }))]
                    if *item == ids::HTUI_FEAT_1),
            "{name}: {emitted:?}"
        );
        assert_eq!(pane.stack(), views::RUNS_COUNTING, "{name}");
        pane.on_reply(
            &StoreReply::Orch(OrchReply::CloseOutPreview(Box::new(cited()))),
            &mut shell.ctx(),
        );
        assert_eq!(
            pane.stack(),
            views::RUNS_CONFIRM,
            "{name}: the checklist is up"
        );
    }
}

/// MOD-135 R1b F2: the hook keeps a mode that holds typed text or an action on its way, and
/// the status line says why the checklist did not open; nothing is asked for.
#[tokio::test]
async fn the_close_out_hook_keeps_typed_text_and_says_so() {
    let shell = Shell::new();
    let kept: Vec<(&str, Mode, &str)> = vec![
        (
            "rejection note",
            Mode::RejectNote {
                run: ids::RUN_1,
                step: ids::STEP_PLAN,
                field: TextField::new(),
            },
            CLOSE_OUT_AFTER_TYPING,
        ),
        (
            "follow-up",
            Mode::FollowUp {
                step: ids::STEP_PLAN,
                field: TextField::new(),
            },
            CLOSE_OUT_AFTER_TYPING,
        ),
        (
            "unblocking",
            Mode::RunOn(RunOnStage::Unblocking {
                on: BoxId::default(),
                host: "ODD-BOX".to_owned(),
            }),
            CLOSE_OUT_AFTER_START,
        ),
    ];
    for (name, mode, sentence) in kept {
        let mut pane = pane(&shell).await;
        pane.mode = mode;
        let stack = pane.stack();
        pane.close_out(&shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Error(said)] if said == sentence),
            "{name}: {emitted:?}"
        );
        assert_eq!(pane.stack(), stack, "{name}: the mode is kept");
    }

    // A close-out already up, at any stage, is the close-out: nothing to say or ask.
    let closing: Vec<(&str, Mode)> = vec![
        ("counting", Mode::CloseOut(CloseOutStage::Counting)),
        (
            "typed",
            Mode::CloseOut(CloseOutStage::Typed {
                checklist: Box::new(Checklist::new(cited())),
                names: None,
                field: TextField::new(),
            }),
        ),
        ("in flight", Mode::CloseOut(CloseOutStage::InFlight)),
    ];
    for (name, mode) in closing {
        let mut pane = pane(&shell).await;
        pane.mode = mode;
        let stack = pane.stack();
        pane.close_out(&shell.ctx());
        assert!(shell.emit.take().is_empty(), "{name}");
        assert_eq!(pane.stack(), stack, "{name}");
    }
}

/// MOD-135 M2 D4: the checklist's border names the row keys only when there are rows to move
/// to, and the pane's own hint row is empty while it is up.
#[tokio::test]
async fn the_hint_lists_rows_only_with_citations() {
    let shell = Shell::new();
    let pane = warned(&shell).await;
    assert_eq!(
        Keys::compiled().hint(pane.stack(), pane.hint_spec()),
        "\u{2190}/\u{2192} resolution \u{b7} y next \u{b7} n cancel"
    );
    assert!(pane.key_hint(Keys::compiled(), &shell.theme).is_none());
    let pane = warned_with(&shell, cited()).await;
    let hint = Keys::compiled().hint(pane.stack(), pane.hint_spec());
    assert_eq!(
        hint,
        "j/k row \u{b7} \u{2190}/\u{2192} pick \u{b7} y next \u{b7} t ask"
    );
    assert_eq!(cell_width(&hint), 35, "it fits the border at 43 columns");
    assert!(pane.key_hint(Keys::compiled(), &shell.theme).is_none());
    let rows = drawn_at(&pane, &shell, PANE_WIDTH, 20);
    let (inside, border) = asked(&rows, "Close out");
    assert!(border.contains(&hint), "{rows:#?}");
    assert!(inside.contains("R-ENT-1 addresses"), "{rows:#?}");
}

/// D167: the typed stage wants the item's key exactly; a wrong key clears the field, `n` is a
/// letter there, and once sent every key waits for the answer.
#[tokio::test]
async fn the_close_out_key_must_match_and_other_keys_are_swallowed() {
    let shell = Shell::new();
    let mut pane = warned(&shell).await;
    for swallowed in ['x', 'q', 'j', 'G', '3'] {
        assert_eq!(
            pane.on_key(key(KeyCode::Char(swallowed)), &mut shell.ctx()),
            Handled::Consumed
        );
    }
    assert!(
        footer(&pane)[0].starts_with("close FEAT-1"),
        "still warning"
    );
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());

    type_text(&mut pane, &shell, "FEAT-2n");
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(), [Action::Error(sentence)] if sentence == NOT_THE_KEY),
        "{emitted:?}"
    );
    assert_eq!(footer(&pane)[2], "", "the field is cleared");

    type_text(&mut pane, &shell, "FEAT-1");
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert_eq!(
        emitted.iter().filter_map(sent_command).collect::<Vec<_>>(),
        [&Command::CloseOut {
            item: ids::HTUI_FEAT_1,
            resolution: Resolution::Done,
            names: None,
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        }]
    );
    for swallowed in [KeyCode::Esc, KeyCode::Char('y'), KeyCode::Enter] {
        assert_eq!(
            pane.on_key(key(swallowed), &mut shell.ctx()),
            Handled::Consumed
        );
    }
    assert!(shell.emit.is_empty() && pane.captures_input(), "in flight");

    pane.on_reply(
        &StoreReply::Orch(OrchReply::Done(Box::new(CommandOutcome::ClosedOut {
            item: ids::HTUI_FEAT_1,
            summary: DocumentId::new(),
            version: 2,
        }))),
        &mut shell.ctx(),
    );
    assert!(!pane.captures_input(), "the answer ends the close-out");

    // A refused close-out ends it too; the sentence is the status line's.
    let mut pane = warned(&shell).await;
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    type_text(&mut pane, &shell, "FEAT-1");
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    pane.on_reply(
        &StoreReply::Failed {
            request: CLOSE_OUT,
            message: "refused".to_owned(),
        },
        &mut shell.ctx(),
    );
    assert!(!pane.captures_input());

    // `Esc` leaves the typed stage.
    let mut pane = warned(&shell).await;
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Esc), &mut shell.ctx());
    assert!(!pane.captures_input());
}

/// D201: the pane captures exactly while it is not browsing, and a `CONTROL` chord always
/// passes so `ctrl-c` quits from any mode.
#[tokio::test]
async fn captures_input_follows_the_mode() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert!(!pane.captures_input(), "browsing");
    assert_eq!(pane.on_key(ctrl_c, &mut shell.ctx()), Handled::Pass);

    for (opener, name) in [
        (key(KeyCode::Char('x')), "a note"),
        (key(KeyCode::Char('c')), "a y/n"),
        (shift('C'), "a close-out"),
        (key(KeyCode::Char('o')), "a document"),
    ] {
        pane.on_key(opener, &mut shell.ctx());
        assert!(pane.captures_input(), "{name} captures");
        assert_eq!(
            pane.on_key(ctrl_c, &mut shell.ctx()),
            Handled::Pass,
            "{name} lets `ctrl-c` through"
        );
        pane.on_key(key(KeyCode::Esc), &mut shell.ctx());
        assert!(!pane.captures_input(), "{name} ends on `Esc`");
    }

    pane.on_key(key(KeyCode::Char('x')), &mut shell.ctx());
    pane.on_item_change(Some(ids::HTUI_ANA_2));
    assert!(!pane.captures_input(), "a new item drops whatever was open");
}
