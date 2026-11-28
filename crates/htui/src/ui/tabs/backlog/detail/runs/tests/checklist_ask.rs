//! The `checklist_ask` topic of `tests`.
#![cfg(test)]

use super::*;

/// `warned_with` a checklist that lists one suspect citation, so its hint row is the long one.
async fn warned_with_a_row(shell: &Shell) -> RunsTab {
    let checklist = checklist::tests::checklist_of(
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
    );
    warned_with(shell, checklist::tests::preview_of(checklist)).await
}

/// MOD-136 M3 T7 (D2's re-ask): `t` on the checklist sends one `CoordinatorAsk` for the item,
/// stays on the checklist and says it asked; the person's own choices are untouched.
#[tokio::test]
async fn t_on_the_checklist_asks_the_coordinator() {
    let shell = Shell::new();
    let mut pane = warned_with_a_row(&shell).await;
    assert_eq!(
        pane.on_key(key(KeyCode::Char('t')), &mut shell.ctx()),
        Handled::Consumed
    );
    let sent = requests(shell.emit.take());
    assert!(
        matches!(sent.as_slice(), [StoreRequest::CoordinatorAsk { item }]
            if *item == ids::HTUI_FEAT_1),
        "one ask for the item and nothing else: {sent:?}"
    );
    assert!(pane.captures_input(), "the checklist stays up");
    assert!(
        footer(&pane)
            .iter()
            .any(|row| row == "asked the coordinator"),
        "the checklist says it asked: {:?}",
        footer(&pane)
    );
    // The next read of the runs clears the notice: the turn's rows come with it.
    let runs = feat_1_runs().await;
    pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
    assert!(
        !footer(&pane)
            .iter()
            .any(|row| row == "asked the coordinator"),
        "a read clears the notice: {:?}",
        footer(&pane)
    );
}

/// A refused ask (no coordinator is set) puts its sentence on the checklist's notice line,
/// which a read does not clear.
#[tokio::test]
async fn a_refused_ask_shows_its_sentence_on_the_checklist() {
    let shell = Shell::new();
    let mut pane = warned_with_a_row(&shell).await;
    pane.on_key(key(KeyCode::Char('t')), &mut shell.ctx());
    let _ = shell.emit.take();
    pane.on_reply(
        &StoreReply::Failed {
            request: "coordinator_ask",
            message: "htui has no coordinator agent: Settings sets one".to_owned(),
        },
        &mut shell.ctx(),
    );
    let rows = footer(&pane);
    assert!(
        rows.iter()
            .any(|row| row == "htui has no coordinator agent: Settings sets one"),
        "the sentence is on the notice line: {rows:?}"
    );
    assert!(
        !rows.iter().any(|row| row == "asked the coordinator"),
        "the refusal replaces the claim: {rows:?}"
    );
    let runs = feat_1_runs().await;
    pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
    assert!(
        footer(&pane)
            .iter()
            .any(|row| row == "htui has no coordinator agent: Settings sets one"),
        "a read leaves a refusal on the checklist"
    );
}

/// `t` is the checklist's: on a run row with no checklist up it sends nothing.
#[tokio::test]
async fn t_without_a_checklist_sends_nothing() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    let handled = pane.on_key(key(KeyCode::Char('t')), &mut shell.ctx());
    assert_eq!(handled, Handled::Pass, "the pane leaves `t` alone");
    assert!(shell.emit.take().is_empty(), "nothing is sent");
}

/// Snapshot: the checklist's hint row names `t` through the stack.
#[tokio::test]
async fn the_checklist_hint_names_the_ask_key() {
    let shell = Shell::new();
    let pane = warned_with_a_row(&shell).await;
    insta::assert_snapshot!(
        "checklist_hint_ask_coordinator",
        Keys::compiled().hint(pane.stack(), pane.hint_spec())
    );
}

/// The catalogue's row resolves in the checklist's stack and nowhere a browse key lives.
#[test]
fn the_ask_key_is_the_checklists_alone() {
    let keys = Keys::compiled();
    let chord = KeyChord::new(KeyCode::Char('t'), KeyModifiers::NONE);
    assert_eq!(
        keys.actions(views::RUNS_CONFIRM, chord),
        [Act::RunsAskCoordinator]
    );
    assert!(
        keys.actions(views::RUNS_BROWSE, chord).is_empty(),
        "browsing has no `t`"
    );
}
