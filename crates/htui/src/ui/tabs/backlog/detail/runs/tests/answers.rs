//! The `answers` topic of `tests`.
#![cfg(test)]

use super::*;

/// D14: a digit on a step with a pending request answers it with that option's id.
#[tokio::test]
async fn a_digit_answers_the_pending_request_under_the_cursor() {
    let shell = Shell::new();
    let (mut pane, pending) = asking(&shell).await;
    assert_eq!(pane.selected_step(), Some(ids::STEP_PRD));

    assert_eq!(
        pane.on_key(key(KeyCode::Char('2')), &mut shell.ctx()),
        Handled::Consumed
    );
    let sent = requests(shell.emit.take());
    assert!(
        matches!(sent.as_slice(), [StoreRequest::AnswerPermission { permission, option_id }]
            if *permission == pending.id && option_id == "reject"),
        "one answer, the second option's id: {sent:?}"
    );
}

/// MOD-115 M2 D7: the answers are `answer.option_*` rows: a rebound option answers, and its
/// old digit passes on (it selects a tab).
#[tokio::test]
async fn a_rebound_answer_answers_and_its_old_digit_passes() {
    let mut shell = Shell::new();
    shell.keys =
        crate::keys::load_str("version = 2\n[answer]\noption_2 = \"f8\"\n").expect("the keys load");
    let (mut pane, pending) = asking(&shell).await;
    // RV1 H2: the request's options name the answers in force.
    let [_, options] = permission_lines(&pending, &shell.keys, &Theme::default());
    let options = text(&options);
    assert!(
        options.contains(" 1  Allow once") && options.contains(" F8  Reject once"),
        "{options:?}"
    );
    assert!(!options.contains(" 2 "), "{options:?}");
    assert_eq!(
        pane.on_key(key(KeyCode::Char('2')), &mut shell.ctx()),
        Handled::Pass
    );
    assert!(
        requests(shell.emit.take()).is_empty(),
        "`2` answers nothing"
    );
    assert_eq!(
        pane.on_key(key(KeyCode::F(8)), &mut shell.ctx()),
        Handled::Consumed
    );
    let sent = requests(shell.emit.take());
    assert!(
        matches!(sent.as_slice(), [StoreRequest::AnswerPermission { permission, option_id }]
            if *permission == pending.id && option_id == "reject"),
        "the second option's id: {sent:?}"
    );
}

/// MOD-115 M2 RV1 H2: the rejection note, the follow-up and the close-out's naming and typed
/// stages name the submit key in force (`Enter` under the compiled keys); `Esc` is written as
/// is (MD7). MOD-150 M2 review L4: the naming stage's submit moves on to the typed stage, so
/// its verb is `next`, not `close`.
#[test]
fn the_field_hints_name_the_submit_key_in_force() {
    let keys = crate::keys::load_str("version = 2\n[field]\nsubmit = \"ctrl-t\"\n")
        .expect("the keys load");
    for (spec, verb) in [
        (REJECT_HINT, "reject"),
        (FOLLOW_UP_HINT, "send"),
        (NAMING_HINT, "next"),
        (TYPED_HINT, "close"),
    ] {
        assert_eq!(
            Keys::compiled().hint(views::CAPTURE, spec),
            format!("Enter {verb} \u{b7} Esc cancel")
        );
        assert_eq!(
            keys.hint(views::CAPTURE, spec),
            format!("Ctrl+t {verb} \u{b7} Esc cancel")
        );
    }
}

/// MOD-115 M2 D7: the close-out warning's resolution keys are the `[choice]` rows: a rebound
/// one cycles the resolution, the old letter no longer does.
#[tokio::test]
async fn a_rebound_resolution_key_cycles_and_the_old_letter_does_not() {
    let mut shell = Shell::new();
    shell.keys =
        crate::keys::load_str("version = 2\n[choice]\nnext = \"ctrl-n\"\n").expect("the keys load");
    let mut pane = warned(&shell).await;
    // RV1 H2: the warning's hint names the resolution keys in force.
    assert_eq!(
        shell.keys.hint(pane.stack(), pane.hint_spec()),
        "\u{2190}/Ctrl+n resolution \u{b7} y next \u{b7} n cancel"
    );
    assert_eq!(
        Keys::compiled().hint(pane.stack(), pane.hint_spec()),
        "\u{2190}/\u{2192} resolution \u{b7} y next \u{b7} n cancel"
    );
    let before = footer(&pane);
    pane.on_key(key(KeyCode::Char('l')), &mut shell.ctx());
    assert_eq!(footer(&pane), before, "`l` is no resolution key now");
    pane.on_key(
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL),
        &mut shell.ctx(),
    );
    let after = footer(&pane);
    assert_ne!(after, before, "`ctrl-n` cycles the resolution");
    // `choice.toggle` steps forward too, as the `?` box lists it.
    pane.on_key(key(KeyCode::Char(' ')), &mut shell.ctx());
    assert_ne!(footer(&pane), after, "Space cycles the resolution");
}

/// MOD-115 M2 RV1 repair 1 (MD4): before M2 the warning took only its arrows and `h`/`l`,
/// so a version-1 `[confirm] yes = ["space"]` continued it on `Space`, and still does:
/// `choice.toggle` steps aside here, and the hint names `Space` as the continue key.
#[tokio::test]
async fn a_version_1_yes_on_space_continues_the_warning() {
    let mut shell = Shell::new();
    shell.keys =
        crate::keys::load_str("version = 1\n[confirm]\nyes = [\"space\"]\n").expect("loads");
    let mut pane = warned(&shell).await;
    assert_eq!(
        shell.keys.hint(pane.stack(), pane.hint_spec()),
        "\u{2190}/\u{2192} resolution \u{b7} Space next \u{b7} n cancel"
    );
    let resolution = picked(&pane);
    assert_eq!(
        pane.on_key(key(KeyCode::Char(' ')), &mut shell.ctx()),
        Handled::Consumed
    );
    assert!(
        matches!(
            &pane.mode,
            Mode::CloseOut(CloseOutStage::Typed { checklist, .. })
                if checklist.preview.resolution == resolution
        ),
        "Space nexts: {:?}",
        pane.mode
    );
}

/// D14: a second digit while the first answer is in flight sends nothing. Its
/// `AnswerPermission` would supersede the first in the app's staleness gate
/// (`App::dispatch`), so the first answer's `PermissionAnswered` would be dropped and the
/// second's `already answered` refusal would be all the status line showed. The request stays
/// taken while a relay view drawn before the answer still lists it; a refusal frees it.
#[tokio::test]
async fn a_second_digit_while_the_answer_is_in_flight_sends_nothing() {
    let shell = Shell::new();
    let (mut pane, pending) = asking(&shell).await;

    assert_eq!(
        pane.on_key(key(KeyCode::Char('1')), &mut shell.ctx()),
        Handled::Consumed
    );
    assert_eq!(
        pane.on_key(key(KeyCode::Char('2')), &mut shell.ctx()),
        Handled::Consumed,
        "the step still shows its request, so the digit is still the pane's"
    );
    let sent = requests(shell.emit.take());
    assert!(
        matches!(sent.as_slice(), [StoreRequest::AnswerPermission { permission, option_id }]
            if *permission == pending.id && option_id == "allow"),
        "exactly one answer, the first digit's: {sent:?}"
    );

    // A view read before the answer landed still lists the request as pending.
    pane.on_reply(
        &relay(ids::HTUI_FEAT_1, vec![pending.clone()], Vec::new()),
        &mut shell.ctx(),
    );
    pane.on_reply(
        &StoreReply::PermissionAnswered {
            permission: pending.id,
        },
        &mut shell.ctx(),
    );
    let _ = shell.emit.take();
    assert_eq!(
        pane.on_key(key(KeyCode::Char('2')), &mut shell.ctx()),
        Handled::Consumed
    );
    assert!(
        shell.emit.is_empty(),
        "an answered request is never answered again: {:?}",
        shell.emit.take()
    );

    // A refused answer leaves the request open to another try.
    let (mut pane, pending) = asking(&shell).await;
    pane.on_key(key(KeyCode::Char('1')), &mut shell.ctx());
    let _ = shell.emit.take();
    pane.on_reply(
        &StoreReply::Failed {
            request: "answer_permission",
            message: htui_core::model::EXECUTOR_GONE.to_owned(),
        },
        &mut shell.ctx(),
    );
    let _ = shell.emit.take();
    pane.on_key(key(KeyCode::Char('2')), &mut shell.ctx());
    let sent = requests(shell.emit.take());
    assert!(
        matches!(sent.as_slice(), [StoreRequest::AnswerPermission { permission, option_id }]
            if *permission == pending.id && option_id == "reject"),
        "after a refusal the next digit answers again: {sent:?}"
    );
}

/// D14, OQ-4: offline the relay read is an empty view (`try_serve`); the pane takes it
/// quietly - no request, no strip, no `cancel requested`, and the digits stay tab select.
#[tokio::test]
async fn an_empty_relay_view_draws_nothing_and_digits_pass() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    let before = lines(&pane, &shell);
    pane.on_reply(
        &relay(ids::HTUI_FEAT_1, Vec::new(), Vec::new()),
        &mut shell.ctx(),
    );
    assert!(shell.emit.is_empty(), "{:?}", shell.emit.take());
    assert_eq!(
        pane.on_key(key(KeyCode::Char('1')), &mut shell.ctx()),
        Handled::Pass
    );
    assert!(shell.emit.is_empty(), "{:?}", shell.emit.take());
    assert_eq!(
        lines(&pane, &shell),
        before,
        "the drawing is the one with no view"
    );
}

/// D14, `chat/mod.rs`: while a request is pending every digit is the pane's, so one past the
/// offered options neither answers nor switches the tab.
#[tokio::test]
async fn a_digit_past_the_offered_options_is_consumed_and_sends_nothing() {
    let shell = Shell::new();
    let (mut pane, _) = asking(&shell).await;
    for digit in ['3', '5', '9'] {
        assert_eq!(
            pane.on_key(key(KeyCode::Char(digit)), &mut shell.ctx()),
            Handled::Consumed,
            "`{digit}`"
        );
    }
    assert!(shell.emit.is_empty(), "{:?}", shell.emit.take());
}

/// D14: with nothing pending under the cursor a digit passes on to the global tab select.
#[tokio::test]
async fn a_digit_with_no_pending_request_passes_to_tab_select() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    assert_eq!(
        pane.on_key(key(KeyCode::Char('1')), &mut shell.ctx()),
        Handled::Pass,
        "no relay view at all"
    );

    let elsewhere = pending_on(ids::RUN_1, ids::STEP_PLAN, None, two_options());
    pane.on_reply(
        &relay(ids::HTUI_FEAT_1, vec![elsewhere], Vec::new()),
        &mut shell.ctx(),
    );
    assert_eq!(pane.selected_step(), Some(ids::STEP_PRD));
    for digit in ['1', '2', '9'] {
        assert_eq!(
            pane.on_key(key(KeyCode::Char(digit)), &mut shell.ctx()),
            Handled::Pass,
            "a request on another step does not take `{digit}`"
        );
    }
    assert!(shell.emit.is_empty());
}

/// D14: a relay view answered for another item is not this pane's, and an item change drops
/// the one it kept.
#[tokio::test]
async fn a_relay_view_for_another_item_is_dropped() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    let pending = pending_on(ids::RUN_1, ids::STEP_PRD, None, two_options());
    pane.on_reply(
        &relay(ids::HTUI_ANA_2, vec![pending], Vec::new()),
        &mut shell.ctx(),
    );
    assert_eq!(
        pane.on_key(key(KeyCode::Char('1')), &mut shell.ctx()),
        Handled::Pass
    );
    assert!(shell.emit.is_empty());

    let (mut pane, _) = asking(&shell).await;
    pane.on_item_change(Some(ids::HTUI_FEAT_1));
    pane.on_reply(&StoreReply::Runs(feat_1_runs().await), &mut shell.ctx());
    let _ = shell.emit.take();
    assert_eq!(
        pane.on_key(key(KeyCode::Char('1')), &mut shell.ctx()),
        Handled::Pass,
        "an item change forgets the relay view until the next one arrives"
    );
}

/// D14: the summary and the strip are two more lines, each exactly the pane's 43 columns
/// whatever they hold, drawn right under the step's own two.
#[tokio::test]
async fn a_step_with_a_pending_request_takes_two_more_lines_each_forty_three_wide() {
    let theme = Theme::default();
    let long = "a summary far too long for any pane ".repeat(6);
    let four = vec![
        option(
            "allow-once",
            "Allow this one call of a very long tool",
            RelayOptionKind::AllowOnce,
        ),
        option(
            "allow-always",
            "Allow every call like it from now on",
            RelayOptionKind::AllowAlways,
        ),
        option(
            "reject-once",
            "Reject this one call",
            RelayOptionKind::RejectOnce,
        ),
        option(
            "reject-always",
            "Reject every call like it",
            RelayOptionKind::RejectAlways,
        ),
    ];
    assert!(cell_width(&long) >= 200);
    for (summary, options) in [
        (Some("execute: cargo test"), two_options()),
        (Some(long.as_str()), two_options()),
        (None, two_options()),
        (Some("edit: src/lib.rs"), four),
    ] {
        let pending = pending_on(ids::RUN_1, ids::STEP_PRD, summary, options);
        let [asks, strip] = permission_lines(&pending, Keys::compiled(), &theme);
        for line in [&asks, &strip] {
            assert_eq!(
                line.width(),
                PANE,
                "{:?} is not {PANE} columns wide",
                text(line)
            );
        }
        let asks = text(&asks);
        assert!(asks.starts_with(&blank(INDENT)), "{asks:?}");
        let shown = summary.unwrap_or("a permission");
        assert!(
            asks.trim_start()
                .starts_with(&format!("asks: {}", &shown[..shown.len().min(10)])),
            "{asks:?}"
        );
        assert!(text(&strip).contains(" 1  "), "{:?}", text(&strip));
    }

    let shell = Shell::new();
    let (pane, _) = asking(&shell).await;
    let drawn = lines(&pane, &shell);
    let at = drawn
        .iter()
        .position(|line| line.contains("prd"))
        .expect("the `prd` step is listed");
    assert!(
        drawn[at + 2].contains("asks: execute: cargo test"),
        "the summary is right under the step's second line: {drawn:#?}"
    );
    assert!(
        drawn[at + 3].contains(" 1  Allow once   2  Reject once"),
        "and the strip under it: {drawn:#?}"
    );
    assert!(
        drawn[at + 4].contains("plan"),
        "the next step follows: {drawn:#?}"
    );
    assert_eq!(
        drawn.iter().filter(|line| !line.is_empty()).count(),
        2 + 2 + 4 * 2 + 2,
        "the header, the run, four two-line steps and the request's two"
    );
}

/// D14: a run with a pending cancel says so under its grid, which does not move.
#[tokio::test]
async fn a_run_with_a_pending_cancel_says_cancel_requested() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    let before = lines(&pane, &shell);
    pane.on_reply(
        &relay(ids::HTUI_FEAT_1, Vec::new(), vec![ids::RUN_1]),
        &mut shell.ctx(),
    );
    let after = lines(&pane, &shell);
    assert_eq!(
        after[..4],
        before[..4],
        "the header and the run grid are unchanged"
    );
    assert_eq!(
        after[4].trim(),
        "cancel requested",
        "one more line, under the grid: {after:#?}"
    );
    // The browse row stays on the pane's last row (ANA-26 §8); the list above it moves down.
    assert_eq!(after.last(), before.last(), "{after:#?}");
    assert_eq!(
        after[5..after.len() - 1],
        before[4..before.len() - 2],
        "{after:#?}"
    );
}

/// R-51: a `Waiting` frame shows the run waiting without a re-read, and the next frame that
/// invalidates clears it.
#[tokio::test]
async fn a_waiting_frame_shows_the_run_waiting_and_a_later_frame_clears_it() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    let before = lines(&pane, &shell);
    assert!(
        !before
            .iter()
            .any(|line| line.contains("waiting for the walk"))
    );
    pane.on_reply(
        &StoreReply::RunStream(RunFrame {
            item: ids::HTUI_FEAT_1,
            run: Some(ids::RUN_1),
            kind: FrameKind::Waiting,
        }),
        &mut shell.ctx(),
    );
    assert!(shell.emit.is_empty(), "a wait is not a re-read");
    let waiting = lines(&pane, &shell);
    assert!(
        waiting
            .iter()
            .any(|line| line.trim() == "waiting for the walk"),
        "{waiting:#?}"
    );
    assert!(waiting.iter().all(|line| cell_width(line) <= PANE));
    pane.on_reply(
        &StoreReply::RunStream(RunFrame {
            item: ids::HTUI_FEAT_1,
            run: Some(ids::RUN_1),
            kind: FrameKind::Rested(Rest {
                run: RunStatus::AwaitingApproval,
                position: Some(1),
                failure: None,
            }),
        }),
        &mut shell.ctx(),
    );
    assert!(
        is_one_re_read(&requests(shell.emit.take()), ids::HTUI_FEAT_1),
        "the rest re-reads once"
    );
    let after = lines(&pane, &shell);
    assert!(
        !after
            .iter()
            .any(|line| line.contains("waiting for the walk"))
    );
}

/// R-51 (review F1): the walk's own frames (`Changed` at a step start, `SessionDone` after
/// one) land while the command is still queued, so they keep the line; the rest ends it.
#[tokio::test]
async fn a_walks_own_frames_keep_the_waiting_line() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    let frame = |kind| {
        StoreReply::RunStream(RunFrame {
            item: ids::HTUI_FEAT_1,
            run: Some(ids::RUN_1),
            kind,
        })
    };
    let shown = |pane: &_| {
        lines(pane, &shell)
            .iter()
            .any(|line| line.trim() == "waiting for the walk")
    };
    pane.on_reply(&frame(FrameKind::Waiting), &mut shell.ctx());
    assert!(shown(&pane));
    for kind in [
        FrameKind::Changed,
        FrameKind::SessionDone {
            step: ids::STEP_PRD,
        },
        FrameKind::Started,
    ] {
        pane.on_reply(&frame(kind.clone()), &mut shell.ctx());
        let _ = shell.emit.take();
        assert!(shown(&pane), "{kind:?} keeps the line");
    }
    pane.on_reply(&frame(FrameKind::Adopted), &mut shell.ctx());
    let _ = shell.emit.take();
    assert!(!shown(&pane), "Adopted ends the wait");
    pane.on_reply(&frame(FrameKind::Waiting), &mut shell.ctx());
    pane.on_reply(&frame(FrameKind::Error("x".into())), &mut shell.ctx());
    let _ = shell.emit.take();
    assert!(!shown(&pane), "Error ends the wait");
}

/// D14, B-13: an answer, applied or refused, re-reads the runs; the refusal's sentence is on
/// the status line already.
#[tokio::test]
async fn an_answer_reply_re_reads_the_runs() {
    let shell = Shell::new();
    let (mut pane, pending) = asking(&shell).await;
    pane.on_reply(
        &StoreReply::PermissionAnswered {
            permission: pending.id,
        },
        &mut shell.ctx(),
    );
    assert!(is_one_re_read(
        &requests(shell.emit.take()),
        ids::HTUI_FEAT_1
    ));

    pane.on_reply(
        &StoreReply::Failed {
            request: "answer_permission",
            message: htui_core::model::EXECUTOR_GONE.to_owned(),
        },
        &mut shell.ctx(),
    );
    assert!(is_one_re_read(
        &requests(shell.emit.take()),
        ids::HTUI_FEAT_1
    ));
}

// -----------------------------------------------------------------------------------------
// MOD-70 plan D13, D14: a typed follow-up for a running engine step.
// -----------------------------------------------------------------------------------------

/// The `FEAT-1` pane with its cursor step, `prd`, running on the main slot, after `edit` had
/// its say over the run; with every verdict allowed when `actions`, else with none loaded.
async fn following(shell: &Shell, actions: bool, edit: fn(&mut RunSummary)) -> RunsTab {
    let mut runs = feat_1_runs().await;
    runs[0].steps[0].status = StepStatus::Running;
    runs[0].steps[0].fanout_index = 0;
    edit(&mut runs[0]);
    let mut pane = RunsTab::new();
    pane.on_item_change(Some(ids::HTUI_FEAT_1));
    pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
    if actions {
        let actions = verdicts(ids::HTUI_FEAT_1, &pane.runs, true, DocumentId::new());
        pane.on_reply(&StoreReply::RunActions(Box::new(actions)), &mut shell.ctx());
    }
    let _ = shell.emit.take();
    assert_eq!(pane.selected_step(), Some(ids::STEP_PRD));
    pane
}

/// A `RelayView` reply for `item` carrying `follow_ups` and nothing else.
fn relay_with(item: ItemId, follow_ups: Vec<FollowUpView>) -> StoreReply {
    StoreReply::RelayView {
        item,
        view: Box::new(RelayView {
            permissions: Vec::new(),
            cancels: Vec::new(),
            follow_ups,
        }),
        live: LiveView::Unread,
    }
}

/// D14: `i` on a running main step opens the input, for that step, and sends nothing yet.
#[tokio::test]
async fn i_on_a_running_main_step_opens_the_follow_up_input() {
    let shell = Shell::new();
    let mut pane = following(&shell, true, |_| {}).await;
    assert_eq!(
        pane.on_key(key(KeyCode::Char('i')), &mut shell.ctx()),
        Handled::Consumed
    );
    assert!(
        matches!(pane.mode, Mode::FollowUp { step, .. } if step == ids::STEP_PRD),
        "the input is the cursor step's: {:?}",
        pane.mode
    );
    assert!(pane.captures_input());
    assert!(shell.emit.is_empty(), "`i` only opens the input");
    let footer = footer(&pane);
    assert_eq!(footer.len(), 3, "{footer:?}");
    assert_eq!(footer[0], "follow-up for the running step:");
    assert_eq!(footer[2], "Enter send · Esc cancel");
}

/// D12, D14: `i` anywhere but a running main step of a graph run says why and sends nothing,
/// whether or not the run actions have loaded: a follow-up has no verdict to wait on.
#[tokio::test]
async fn i_says_why_on_a_judge_a_parked_or_a_done_step() {
    /// What a case does to the run before `i`.
    type Edit = fn(&mut RunSummary);
    let cases: [(&str, Edit, &str); 4] = [
        (
            "a judge",
            |run| run.steps[0].fanout_index = -1,
            FOLLOW_UP_JUDGE,
        ),
        (
            "a parked step",
            |run| run.steps[0].status = StepStatus::AwaitingApproval,
            FOLLOW_UP_NOT_RUNNING,
        ),
        (
            "a done step",
            |run| run.steps[0].status = StepStatus::Done,
            FOLLOW_UP_NOT_RUNNING,
        ),
        ("a chat", |run| run.kind = RunKind::Chat, FOLLOW_UP_CHAT_RUN),
    ];
    for actions in [true, false] {
        for (name, edit, sentence) in cases {
            let shell = Shell::new();
            let mut pane = following(&shell, actions, edit).await;
            assert_eq!(
                pane.on_key(key(KeyCode::Char('i')), &mut shell.ctx()),
                Handled::Consumed,
                "{name}"
            );
            let emitted = shell.emit.take();
            assert!(
                matches!(emitted.as_slice(), [Action::Error(said)] if said == sentence),
                "{name} (actions loaded: {actions}) says `{sentence}` and sends nothing: \
                     {emitted:?}"
            );
            assert!(!pane.captures_input(), "{name} opens nothing");
        }
    }
}

/// D13, D14: `Enter` sends the text as typed, for the step, and goes back to the list.
#[tokio::test]
async fn enter_sends_a_follow_up_and_returns_to_browse() {
    let shell = Shell::new();
    let mut pane = following(&shell, true, |_| {}).await;
    pane.on_key(key(KeyCode::Char('i')), &mut shell.ctx());
    type_text(&mut pane, &shell, "use the smaller fixture");
    assert_eq!(footer(&pane)[1], "use the smaller fixture", "on screen");
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    let sent = requests(shell.emit.take());
    assert!(
        matches!(sent.as_slice(), [StoreRequest::FollowUp { step, text }]
            if *step == ids::STEP_PRD && text.as_str() == "use the smaller fixture"),
        "one follow-up, the text as typed: {sent:?}"
    );
    assert!(!pane.captures_input(), "and back to the list");
    assert!(matches!(pane.mode, Mode::Browse));
}

/// D2, D12: an empty or blank follow-up says it needs text and stays open.
#[tokio::test]
async fn an_empty_follow_up_stays_open_with_its_sentence() {
    let shell = Shell::new();
    let mut pane = following(&shell, true, |_| {}).await;
    pane.on_key(key(KeyCode::Char('i')), &mut shell.ctx());
    type_text(&mut pane, &shell, "   ");
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(), [Action::Error(said)] if said == FOLLOW_UP_EMPTY),
        "{emitted:?}"
    );
    assert!(
        matches!(pane.mode, Mode::FollowUp { step, .. } if step == ids::STEP_PRD),
        "the input stays open: {:?}",
        pane.mode
    );
}

/// D2, I-5: a credential-shaped follow-up is refused on the typing box, by the rule's name and
/// never by the key, and the input stays open so the text can be edited.
#[tokio::test]
async fn a_credential_shaped_follow_up_stays_open_and_sends_nothing() {
    let key_text = format!("sk-ant-api03-{}", "a".repeat(30));
    let shell = Shell::new();
    let mut pane = following(&shell, true, |_| {}).await;
    pane.on_key(key(KeyCode::Char('i')), &mut shell.ctx());
    assert_eq!(
        pane.on_paste(&format!("try {key_text}"), &mut shell.ctx()),
        Handled::Consumed
    );
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(), [Action::Error(said)]
            if said.contains("anthropic_api_key") && !said.contains("sk-ant")),
        "the rule, not the key, and nothing sent: {emitted:?}"
    );
    assert!(matches!(pane.mode, Mode::FollowUp { .. }), "still open");
}

/// D14: `Esc` leaves the input and sends nothing, as the rejection note's does.
#[tokio::test]
async fn esc_leaves_the_follow_up_input() {
    let shell = Shell::new();
    let mut pane = following(&shell, true, |_| {}).await;
    pane.on_key(key(KeyCode::Char('i')), &mut shell.ctx());
    type_text(&mut pane, &shell, "never mind");
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(
        pane.on_key(ctrl_c, &mut shell.ctx()),
        Handled::Pass,
        "the input lets `ctrl-c` through"
    );
    pane.on_key(key(KeyCode::Esc), &mut shell.ctx());
    assert!(!pane.captures_input(), "`Esc` drops the follow-up");
    assert!(shell.emit.is_empty(), "and sends nothing");
}

/// MOD-22 review M-1's rule for the new field: a bracketed paste is typed into it.
#[tokio::test]
async fn a_paste_reaches_the_follow_up_field() {
    let shell = Shell::new();
    let mut pane = following(&shell, true, |_| {}).await;
    pane.on_key(key(KeyCode::Char('i')), &mut shell.ctx());
    assert_eq!(
        pane.on_paste("use the smaller fixture", &mut shell.ctx()),
        Handled::Consumed
    );
    assert_eq!(footer(&pane)[1], "use the smaller fixture");
    pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
    let sent = requests(shell.emit.take());
    assert!(
        matches!(sent.as_slice(), [StoreRequest::FollowUp { text, .. }]
            if text.as_str() == "use the smaller fixture"),
        "{sent:?}"
    );
}

/// D13: a follow-up, queued or refused, re-reads the runs (and so the relay view); the
/// refusal's sentence is on the status line already.
#[tokio::test]
async fn a_follow_up_reply_re_reads_the_runs() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    pane.on_reply(
        &StoreReply::FollowUpQueued {
            step: ids::STEP_PRD,
        },
        &mut shell.ctx(),
    );
    assert!(is_one_re_read(
        &requests(shell.emit.take()),
        ids::HTUI_FEAT_1
    ));

    pane.on_reply(
        &StoreReply::Failed {
            request: "follow_up",
            message: FOLLOW_UP_SESSION_ENDED.to_owned(),
        },
        &mut shell.ctx(),
    );
    assert!(is_one_re_read(
        &requests(shell.emit.take()),
        ids::HTUI_FEAT_1
    ));
}

/// D14, blueprint B-7: a step's newest follow-up is one more line (queued, sent) or three
/// (refused: the label and its reason, wrapped), each exactly the pane's 43 columns from
/// column 2, and PRD Q7's pending label is read whole.
#[tokio::test]
async fn a_step_with_a_follow_up_takes_its_lines_each_forty_three_wide() {
    let theme = Theme::default();
    for (status, resolution, expected) in [
        (RunCommandStatus::Pending, None, 1),
        (RunCommandStatus::Applied, None, 1),
        (RunCommandStatus::Refused, Some(FOLLOW_UP_SESSION_ENDED), 3),
    ] {
        let view = follow_up(ids::STEP_PRD, status, resolution);
        let drawn = follow_up_lines(&view, &theme);
        assert_eq!(drawn.len(), expected, "{status:?}: {drawn:?}");
        for line in &drawn {
            assert_eq!(line.width(), PANE, "{:?} is not {PANE} wide", text(line));
            assert!(
                text(line).starts_with(&blank(FOLLOW_UP_INDENT)),
                "{:?} starts at column {FOLLOW_UP_INDENT}",
                text(line)
            );
        }
        let first = text(&drawn[0]);
        let label = match status {
            RunCommandStatus::Pending => FOLLOW_UP_QUEUED,
            RunCommandStatus::Applied => FOLLOW_UP_SENT,
            _ => FOLLOW_UP_REFUSED,
        };
        assert_eq!(first.trim(), label, "the label, whole");
        if let Some(resolution) = resolution {
            let reason: Vec<String> = drawn[1..]
                .iter()
                .map(|line| text(line).trim().to_owned())
                .collect();
            assert_eq!(reason.join(" "), resolution, "the reason, whole");
        }
    }

    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    pane.on_reply(
        &relay_with(
            ids::HTUI_FEAT_1,
            vec![follow_up(ids::STEP_PRD, RunCommandStatus::Pending, None)],
        ),
        &mut shell.ctx(),
    );
    let drawn = lines(&pane, &shell);
    let at = drawn
        .iter()
        .position(|line| line.contains("prd"))
        .expect("the `prd` step is listed");
    assert_eq!(
        drawn[at + 2],
        format!("{}{FOLLOW_UP_QUEUED}", blank(FOLLOW_UP_INDENT)),
        "the pending line is right under the step's second line: {drawn:#?}"
    );
    assert!(
        drawn[at + 3].contains("plan"),
        "the next step follows: {drawn:#?}"
    );
    assert_eq!(
        drawn.iter().filter(|line| !line.is_empty()).count(),
        2 + 2 + 4 * 2 + 1,
        "only the step with the follow-up grew: {drawn:#?}"
    );

    pane.on_reply(
        &relay_with(
            ids::HTUI_FEAT_1,
            vec![follow_up(
                ids::STEP_PRD,
                RunCommandStatus::Refused,
                Some(FOLLOW_UP_SESSION_ENDED),
            )],
        ),
        &mut shell.ctx(),
    );
    let drawn = lines(&pane, &shell);
    assert!(drawn[at + 2].contains(FOLLOW_UP_REFUSED), "{drawn:#?}");
    assert!(
        drawn[at + 5].contains("plan"),
        "three lines, then the next step: {drawn:#?}"
    );
}

/// Blueprint B-7: every reason D12 refuses a queued follow-up with fits two lines of the 41
/// columns a follow-up line has, the scrubber's with the longest rule name in `scrub.rs`.
#[test]
fn every_follow_up_resolution_fits_two_lines() {
    let theme = Theme::default();
    let scrubbed: Vec<String> = [
        "anthropic_api_key",
        "aws_access_key_id",
        "stripe_secret_key",
    ]
    .into_iter()
    .map(executor_scrub_refusal)
    .collect();
    let mut reasons = vec![
        FOLLOW_UP_SESSION_ENDED,
        FOLLOW_UP_SESSION_CANCELLED,
        FOLLOW_UP_RUN_CANCELLED,
    ];
    reasons.extend(scrubbed.iter().map(String::as_str));
    for reason in reasons {
        let rows = cells::wrap(reason, PANE - FOLLOW_UP_INDENT);
        assert!(
            rows.len() <= 2,
            "{reason:?} takes {} lines: {rows:?}",
            rows.len()
        );
        let view = follow_up(ids::STEP_PRD, RunCommandStatus::Refused, Some(reason));
        let drawn = follow_up_lines(&view, &theme);
        let shown: Vec<String> = drawn
            .iter()
            .skip(1)
            .map(|line| text(line).trim().to_owned())
            .collect();
        assert_eq!(shown.join(" "), reason, "nothing of {reason:?} is cut");
    }
}
