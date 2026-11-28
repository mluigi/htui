//! The `run_on_picker` topic of `tests`.
#![cfg(test)]

use super::*;

/// The `RunOnChoices` reply for `FEAT-1`.
fn choices_reply(choices: BoxChoices) -> StoreReply {
    StoreReply::RunOnChoices {
        item: ids::HTUI_FEAT_1,
        this_box: Some(ids::BOX),
        choices: Box::new(choices),
    }
}

/// Whether `emitted` asks for `FEAT-1`'s box choices.
fn asks_for_choices(emitted: &[Action]) -> bool {
    emitted.iter().any(|action| {
        matches!(action, Action::Store(StoreRequest::RunOnChoices { item })
            if *item == ids::HTUI_FEAT_1)
    })
}

/// The `StartRun` sent to `on`.
fn started_on(on: BoxId) -> Command {
    Command::StartRun {
        item: ids::HTUI_FEAT_1,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: Some(ids::WORKSPACE_PLATFORM),
        on: Some(on),
    }
}

/// A `FEAT-1` pane whose verdicts allow, with `O`'s picker open over [`run_on_choices`].
async fn picking(shell: &Shell) -> RunsTab {
    let (mut pane, _) = driven(shell, true).await;
    assert_eq!(pane.on_key(shift('O'), &mut shell.ctx()), Handled::Consumed);
    assert!(asks_for_choices(&shell.emit.take()));
    pane.on_reply(&choices_reply(run_on_choices(&[])), &mut shell.ctx());
    let _ = shell.emit.take();
    pane
}

#[tokio::test]
async fn o_shift_opens_the_picker_and_y_starts_on_the_chosen_box() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    assert_eq!(pane.on_key(shift('O'), &mut shell.ctx()), Handled::Consumed);
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(), [Action::Store(StoreRequest::RunOnChoices { item })]
            if *item == ids::HTUI_FEAT_1),
        "`O` asks for the boxes and nothing else: {emitted:?}"
    );
    assert!(pane.captures_input(), "the picker is up while it loads");
    pane.on_reply(&choices_reply(run_on_choices(&[])), &mut shell.ctx());
    assert!(shell.emit.take().is_empty(), "the list sends nothing");
    // DESKTOP-HTUI, then ODD-BOX, then SECOND-BOX.
    for _ in 0..2 {
        pane.on_key(key(KeyCode::Char('j')), &mut shell.ctx());
    }
    assert_eq!(
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx()),
        Handled::Consumed
    );
    let emitted = shell.emit.take();
    assert_eq!(emitted.len(), 1, "{emitted:?}");
    assert_eq!(sent_command(&emitted[0]), Some(&started_on(second())));
    assert!(!pane.captures_input(), "a choice goes back to browsing");
}

#[tokio::test]
async fn the_picker_names_executor_age_and_missing_tags() {
    let shell = Shell::new();
    let pane = picking(&shell).await;
    let rows = drawn_at(&pane, &shell, PANE_WIDTH, 16);
    let joined = rows.join("\n");
    for needle in [
        "Run on",
        "DESKTOP-HTUI \u{b7} this box",
        "tui \u{b7} seen 12 s \u{b7} ready",
        "robot \u{b7} seen 3 h \u{b7} ready",
        "worker \u{b7} seen 4 min \u{b7} ready",
        "tui \u{b7} seen 2 d \u{b7} needs cuda, gpu",
        "j/k move \u{b7} y choose \u{b7} n close",
    ] {
        assert!(joined.contains(needle), "{needle:?}:\n{joined}");
    }
    insta::assert_snapshot!("the_run_on_picker", joined);
}

#[tokio::test]
async fn a_box_missing_tags_or_with_an_unknown_executor_is_not_chosen() {
    let shell = Shell::new();
    let mut pane = picking(&shell).await;
    pane.on_key(key(KeyCode::Char('j')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(), [Action::Error(sentence)] if sentence
            == "box ODD-BOX's executor `robot` is not known to this build; set it in \
                    Settings \u{203a} Boxes or choose another box"),
        "{emitted:?}"
    );
    assert!(pane.captures_input(), "the picker stays up");
    for _ in 0..2 {
        pane.on_key(key(KeyCode::Char('j')), &mut shell.ctx());
    }
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(), [Action::Error(sentence)]
            if sentence == "box TINY-BOX is missing tags: cuda, gpu"),
        "{emitted:?}"
    );
    assert!(pane.captures_input(), "the picker stays up");
    assert_eq!(
        pane.on_key(key(KeyCode::Esc), &mut shell.ctx()),
        Handled::Consumed
    );
    assert!(shell.emit.take().is_empty(), "closing sends nothing");
    assert!(!pane.captures_input());
}

/// `choices` with `SECOND-BOX` lacking a checkout of `repos`.
fn second_without_checkout(mut choices: BoxChoices, repos: &[&str]) -> BoxChoices {
    for choice in &mut choices.boxes {
        if choice.box_id == second() {
            choice.no_checkout = repos.iter().map(|repo| (*repo).to_owned()).collect();
        }
    }
    choices
}

/// The engine's `NoCheckout` sentence for `SECOND-BOX`.
const SECOND_NO_CHECKOUT: &str = "box SECOND-BOX has no checkout of core, docs; open htui on \
                                      that box and set the path in Settings \u{203a} Hierarchy, \
                                      or choose another box";

/// MOD-43 M1 R1a: a box with no checkout of the item's repos is listed, says so in place of
/// `ready`, and `y` on it puts the engine's sentence on the status line and sends nothing.
#[tokio::test]
async fn a_box_with_no_checkout_is_listed_but_not_chosen() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    pane.on_key(shift('O'), &mut shell.ctx());
    let _ = shell.emit.take();
    pane.on_reply(
        &choices_reply(second_without_checkout(
            run_on_choices(&[]),
            &["core", "docs"],
        )),
        &mut shell.ctx(),
    );
    // Wide enough for the whole line.
    let joined = drawn_at(&pane, &shell, 100, 16).join("\n");
    assert!(
        joined.contains("worker \u{b7} seen 4 min \u{b7} no checkout of core, docs"),
        "{joined}"
    );
    // DESKTOP-HTUI, then ODD-BOX, then SECOND-BOX.
    for _ in 0..2 {
        pane.on_key(key(KeyCode::Char('j')), &mut shell.ctx());
    }
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(), [Action::Error(sentence)]
            if sentence == SECOND_NO_CHECKOUT),
        "{emitted:?}"
    );
    assert!(pane.captures_input(), "the picker stays up");
}

/// MOD-43 M1 R1a: the offer lists a box with the tags but no checkout, and `y` on it is
/// refused before `Unblock`, so the item is never unblocked for a start that would fail.
#[tokio::test]
async fn the_offer_never_unblocks_for_a_box_with_no_checkout() {
    let shell = Shell::new();
    let mut pane = refused_for_gpu(&shell).await;
    pane.on_reply(
        &choices_reply(second_without_checkout(
            run_on_choices(&["gpu"]),
            &["core", "docs"],
        )),
        &mut shell.ctx(),
    );
    let joined = drawn_at(&pane, &shell, 100, 16).join("\n");
    assert!(joined.contains("no checkout of core, docs"), "{joined}");
    // ODD-BOX, then SECOND-BOX.
    pane.on_key(key(KeyCode::Char('j')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(), [Action::Error(sentence)]
            if sentence == SECOND_NO_CHECKOUT),
        "no Unblock, only the reason: {emitted:?}"
    );
    assert!(pane.captures_input(), "the offer stays up");
}

#[tokio::test]
async fn o_on_an_item_that_cannot_start_shows_the_r_verdict() {
    assert_refused(shift('O'), "run").await;
}

/// `R` on `FEAT-1` refused for `gpu`: the pane with the offer loading, its emit drained.
async fn refused_for_gpu(shell: &Shell) -> RunsTab {
    let (mut pane, _) = driven(shell, true).await;
    pane.on_key(shift('R'), &mut shell.ctx());
    let _ = shell.emit.take();
    pane.on_reply(
        &StoreReply::Failed {
            request: "start_run",
            message: "orchestrator: item FEAT-1: missing tags: gpu".to_owned(),
        },
        &mut shell.ctx(),
    );
    assert!(
        asks_for_choices(&shell.emit.take()),
        "the refusal asks for the boxes"
    );
    assert!(pane.captures_input(), "the offer is up while it loads");
    pane
}

#[tokio::test]
async fn a_missing_tags_refusal_offers_the_boxes_that_have_them() {
    let shell = Shell::new();
    let mut pane = refused_for_gpu(&shell).await;
    pane.on_reply(&choices_reply(run_on_choices(&["gpu"])), &mut shell.ctx());
    let rows = drawn_at(&pane, &shell, PANE_WIDTH, 16);
    let joined = rows.join("\n");
    assert!(joined.contains("Run on a box with gpu"), "{joined}");
    // The run grid names DESKTOP-HTUI as the run's box; the offer does not list it.
    assert!(
        !joined.contains("this box"),
        "this box lacks gpu:\n{joined}"
    );
    assert!(
        !joined.contains("TINY-BOX"),
        "TINY-BOX lacks gpu:\n{joined}"
    );
    insta::assert_snapshot!("the_run_on_offer", joined);

    // ODD-BOX, then SECOND-BOX.
    pane.on_key(key(KeyCode::Char('j')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert_eq!(emitted.len(), 1, "{emitted:?}");
    assert_eq!(
        sent_command(&emitted[0]),
        Some(&Command::Unblock {
            item: ids::HTUI_FEAT_1
        })
    );
    assert!(pane.captures_input(), "it waits for the unblock");

    pane.on_reply(
        &StoreReply::Orch(OrchReply::Done(Box::new(CommandOutcome::Unblocked {
            item: ids::HTUI_FEAT_1,
            case: UnblockCase::Reopen,
            rest: None,
        }))),
        &mut shell.ctx(),
    );
    let emitted = shell.emit.take();
    let commands: Vec<&Command> = emitted.iter().filter_map(sent_command).collect();
    assert_eq!(commands, [&started_on(second())], "{emitted:?}");
    assert!(!pane.captures_input(), "the start goes back to browsing");
}

#[tokio::test]
async fn a_refused_unblock_ends_the_offer() {
    let shell = Shell::new();
    let mut pane = refused_for_gpu(&shell).await;
    pane.on_reply(&choices_reply(run_on_choices(&["gpu"])), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('j')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    let _ = shell.emit.take();
    pane.on_reply(
        &StoreReply::Failed {
            request: "unblock",
            message: "orchestrator: the item is not blocked".to_owned(),
        },
        &mut shell.ctx(),
    );
    assert!(!pane.captures_input());
    let commands: Vec<Command> = shell
        .emit
        .take()
        .iter()
        .filter_map(sent_command)
        .cloned()
        .collect();
    assert!(commands.is_empty(), "nothing starts: {commands:?}");
}

#[tokio::test]
async fn any_other_key_drops_the_offer() {
    let shell = Shell::new();
    let mut pane = refused_for_gpu(&shell).await;
    pane.on_reply(&choices_reply(run_on_choices(&["gpu"])), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('x')), &mut shell.ctx());
    assert!(!pane.captures_input(), "`x` drops the offer");
    assert!(shell.emit.take().is_empty(), "and sends nothing");

    // A refusal that is not about tags, or a key between `R` and its refusal, offers nothing.
    let (mut pane, _) = driven(&shell, true).await;
    pane.on_key(shift('R'), &mut shell.ctx());
    pane.on_reply(
        &StoreReply::Failed {
            request: "start_run",
            message: "orchestrator: item FEAT-1 is blocked".to_owned(),
        },
        &mut shell.ctx(),
    );
    assert!(!asks_for_choices(&shell.emit.take()));
    assert!(!pane.captures_input());
    pane.on_key(shift('R'), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    pane.on_reply(
        &StoreReply::Failed {
            request: "start_run",
            message: "orchestrator: item FEAT-1: missing tags: gpu".to_owned(),
        },
        &mut shell.ctx(),
    );
    assert!(!asks_for_choices(&shell.emit.take()));
    assert!(!pane.captures_input());
}

#[tokio::test]
async fn an_offer_with_no_fitting_box_says_so() {
    let shell = Shell::new();
    let mut pane = refused_for_gpu(&shell).await;
    let mut choices = run_on_choices(&["gpu"]);
    for choice in &mut choices.boxes {
        choice.missing = vec!["gpu".to_owned()];
    }
    pane.on_reply(&choices_reply(choices), &mut shell.ctx());
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(), [Action::Error(sentence)] if sentence == "no box has gpu"),
        "{emitted:?}"
    );
    assert!(!pane.captures_input());
}

#[tokio::test]
async fn a_failed_choices_read_leaves_the_picker() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    pane.on_key(shift('O'), &mut shell.ctx());
    let _ = shell.emit.take();
    pane.on_reply(
        &StoreReply::Failed {
            request: "run_on_choices",
            message: htui_store::DATABASE_UNREACHABLE.to_owned(),
        },
        &mut shell.ctx(),
    );
    // The sentence is on the status line already (`app/update.rs`).
    assert!(shell.emit.take().is_empty());
    assert!(!pane.captures_input(), "a failed read leaves the picker");

    pane.on_key(shift('O'), &mut shell.ctx());
    let _ = shell.emit.take();
    assert!(pane.captures_input());
    assert_eq!(
        pane.on_key(key(KeyCode::Esc), &mut shell.ctx()),
        Handled::Consumed
    );
    assert!(!pane.captures_input(), "`Esc` leaves the loading picker");
    // A late reply opens nothing.
    pane.on_reply(&choices_reply(run_on_choices(&[])), &mut shell.ctx());
    assert!(!pane.captures_input());
}

#[tokio::test]
async fn a_picked_run_reads_picked_for_this_run() {
    let shell = Shell::new();
    let run = placed(
        feat_1_runs().await.remove(0),
        TargetId::new(),
        "SECOND-BOX",
        TargetSource::Picked,
    );
    let line = target_line(&run, &shell.theme).expect("a picked run names its box");
    assert_eq!(
        text(&line).trim_end(),
        "runs on SECOND-BOX \u{b7} picked for this run"
    );
    let mut pane = RunsTab::new();
    pane.on_item_change(Some(ids::HTUI_FEAT_1));
    pane.on_reply(&StoreReply::Runs(vec![run]), &mut shell.ctx());
    let _ = shell.emit.take();
    insta::assert_snapshot!(
        "the_list_names_a_picked_run",
        drawn_at(&pane, &shell, PANE_WIDTH, 16).join("\n")
    );
}

#[tokio::test]
async fn a_rebound_run_on_key_is_the_one_used() {
    let mut shell = Shell::new();
    shell.keys = crate::keys::load_str("version = 2\n[backlog.runs]\nstart_run_on = \"ctrl-b\"\n")
        .expect("the keys load");
    let chord = |spec: &str| KeyChord::parse_strict(spec).expect("a valid spec");
    let (mut pane, _) = driven(&shell, true).await;
    let o = shift('O');
    assert_eq!(
        pane.on_key(o, &mut shell.ctx().with_pressed(o, chord("O"))),
        Handled::Pass
    );
    assert!(shell.emit.take().is_empty(), "`O` is no longer the key");
    let ctrl_b = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL);
    assert_eq!(
        pane.on_key(
            ctrl_b,
            &mut shell.ctx().with_pressed(ctrl_b, chord("ctrl-b"))
        ),
        Handled::Consumed
    );
    assert!(asks_for_choices(&shell.emit.take()));
    assert!(pane.captures_input());
}
