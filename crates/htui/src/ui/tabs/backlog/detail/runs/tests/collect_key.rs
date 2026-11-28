//! The `collect_key` topic of `tests`.
#![cfg(test)]

use super::*;

// -----------------------------------------------------------------------------------------
// MOD-132 M3 P9, P10: the collect key, its question, and the key named.
// -----------------------------------------------------------------------------------------

/// A 40-hex tip of one repeated digit.
fn tip(digit: char) -> String {
    digit.to_string().repeat(40)
}

/// A collect question: `web` with host-executing paths over a branch it rewrites, or `api`
/// with paths alone over a branch that did not exist.
fn collect_question(rewrite: bool) -> CollectQuestion {
    let (name, from) = if rewrite {
        ("web", Some(tip('b')))
    } else {
        ("api", None)
    };
    CollectQuestion {
        repo: RepoId::new(),
        repo_name: name.to_owned(),
        local_branch: "htui/item/FEAT-1".to_owned(),
        consent: CollectConsent {
            tip: tip('a'),
            force: from.is_some(),
            from,
            config_paths: vec![".github/workflows/ci.yml".to_owned(), ".envrc".to_owned()],
        },
    }
}

/// A `FEAT-1` pane whose verdicts all allow, the cursor's run's `collect` verdict `collect`.
async fn collecting(shell: &Shell, collect: Result<CollectAsk, String>) -> RunsTab {
    let mut pane = pane(shell).await;
    let mut actions = verdicts(ids::HTUI_FEAT_1, &pane.runs, true, DocumentId::new());
    let run = pane.runs[0].id;
    actions
        .runs
        .get_mut(&run)
        .expect("the run's verdicts")
        .collect = collect;
    pane.on_reply(&StoreReply::RunActions(Box::new(actions)), &mut shell.ctx());
    let _ = shell.emit.take();
    pane
}

/// P9: `b` on a run that runs on this box puts the guard's sentence on the status line and
/// sends nothing.
#[tokio::test]
async fn b_on_a_local_run_shows_the_not_driven_sentence() {
    let shell = Shell::new();
    let probe = pane(&shell).await;
    let sentence = format!(
        "run {} cannot be collected: it runs on this box, so its work is here already",
        probe.runs[0].id
    );
    let mut pane = collecting(&shell, Err(sentence.clone())).await;
    assert_eq!(
        pane.on_key(key(KeyCode::Char('b')), &mut shell.ctx()),
        Handled::Consumed
    );
    let emitted = shell.emit.take();
    assert!(
        matches!(emitted.as_slice(), [Action::Error(said)] if *said == sentence),
        "{emitted:?}"
    );
    assert!(!pane.captures_input(), "a refused collect asks nothing");
    assert_refused(key(KeyCode::Char('b')), "collect").await;
}

/// P9: `b` with no repo to confirm sends `Collect` at once, with no consent.
#[tokio::test]
async fn b_with_nothing_to_confirm_sends_collect_at_once() {
    let (pane, action, _) = allowed_emit(key(KeyCode::Char('b')), 0).await;
    assert_eq!(
        sent_command(&action),
        Some(&Command::Collect {
            run: pane.runs[0].id,
            consents: Vec::new(),
        })
    );
    assert!(!pane.captures_input(), "nothing to confirm asks nothing");
}

/// P9: `b` over a repo that needs the person's consent asks first, naming its paths and the
/// rewrite; `y` sends exactly the asked consents, `n` sends nothing. Snapshot.
#[tokio::test]
async fn b_over_a_needs_consent_repo_asks_first() {
    let ask = CollectAsk {
        questions: vec![collect_question(false), collect_question(true)],
    };
    let shell = Shell::new();
    let mut pane = collecting(&shell, Ok(ask.clone())).await;
    let run = pane.runs[0].id;
    assert_eq!(
        pane.on_key(key(KeyCode::Char('b')), &mut shell.ctx()),
        Handled::Consumed
    );
    assert!(shell.emit.take().is_empty(), "nothing is sent before `y`");
    assert!(pane.captures_input(), "the question captures the keys");
    let rows = drawn_at(&pane, &shell, PANE_WIDTH, 24);
    let (inside, border) = asked(&rows, "Collect branch");
    // The modal wraps each line; the lines themselves are pinned below.
    assert!(inside.contains("`web` replaces"), "{rows:#?}");
    assert!(inside.contains("bbbbbbb"), "{rows:#?}");
    assert!(inside.contains("collect it?"), "{rows:#?}");
    assert!(border.contains("y collect \u{b7} n not now"), "{border:?}");
    assert!(pane.key_hint(Keys::compiled(), &shell.theme).is_none());
    let question = pane
        .question(Keys::compiled())
        .expect("the collect question");
    assert_eq!(
        question.lines,
        [
            "`api` changes .github/workflows/ci.yml, .envrc",
            "`web` changes .github/workflows/ci.yml, .envrc",
            "`web` replaces htui/item/FEAT-1 at bbbbbbb",
            "collect it?",
        ]
    );
    insta::assert_snapshot!("the_collect_question", rows.join("\n"));

    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    let emitted = shell.emit.take();
    let sent: Vec<&Command> = emitted.iter().filter_map(sent_command).collect();
    assert_eq!(
        sent,
        [&Command::Collect {
            run,
            consents: ask.consents(),
        }]
    );
    assert!(!pane.captures_input(), "`y` goes back to browsing");

    let mut pane = collecting(&shell, Ok(ask)).await;
    pane.on_key(key(KeyCode::Char('b')), &mut shell.ctx());
    pane.on_key(key(KeyCode::Char('n')), &mut shell.ctx());
    assert!(shell.emit.take().is_empty(), "`n` sends nothing");
    assert!(!pane.captures_input(), "`n` goes back to browsing");
}

/// [`staged_run`] parked at its `collect` stage.
async fn parked_at_collect() -> RunSummary {
    let mut run = staged_run().await;
    run.status = RunStatus::AwaitingApproval;
    for step in &mut run.steps {
        if stage_of(step.position) == Some(COLLECT_KEY) {
            step.status = StepStatus::AwaitingApproval;
        }
    }
    run
}

/// The list's rows as text.
fn list_texts(pane: &RunsTab, keys: &Keys, theme: &Theme) -> Vec<String> {
    pane.list_lines(keys, theme)
        .0
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect()
}

/// P10: a parked collect step names the collect key on the line after its own.
#[tokio::test]
async fn the_parked_collect_step_names_its_key() {
    let shell = Shell::new();
    let pane = pane_over(&shell, parked_at_collect().await);
    let rows = list_texts(&pane, Keys::compiled(), &shell.theme);
    let collect = rows
        .iter()
        .position(|row| row.contains(COLLECT_TITLE))
        .unwrap_or_else(|| panic!("the collect step is listed: {rows:#?}"));
    let named = rows
        .iter()
        .position(|row| row.trim() == "b collects the branch")
        .unwrap_or_else(|| panic!("the key is named: {rows:#?}"));
    assert!(named > collect + 1, "under the step's two lines: {rows:#?}");
    assert_eq!(
        rows.iter().filter(|row| row.contains("collects")).count(),
        1,
        "{rows:#?}"
    );

    // A collect step that is not parked names nothing.
    let shell = Shell::new();
    let pane = pane_over(&shell, staged_run().await);
    let rows = list_texts(&pane, Keys::compiled(), &shell.theme);
    assert!(
        !rows.iter().any(|row| row.contains("collects")),
        "{rows:#?}"
    );
}

/// P10: a rebound collect key is the one the pane names; an unbound one says where to bind
/// it.
#[tokio::test]
async fn a_rebound_collect_key_is_the_one_named() {
    let shell = Shell::new();
    let pane = pane_over(&shell, parked_at_collect().await);
    let rebound = crate::keys::load_str("version = 2\n[backlog.runs]\ncollect = \"ctrl-b\"\n")
        .expect("loads");
    let rows = list_texts(&pane, &rebound, &shell.theme);
    assert!(
        rows.iter()
            .any(|row| row.trim() == "Ctrl+b collects the branch"),
        "{rows:#?}"
    );
    let unbound =
        crate::keys::load_str("version = 2\n[backlog.runs]\ncollect = []\n").expect("loads");
    let rows = list_texts(&pane, &unbound, &shell.theme);
    let joined: Vec<&str> = rows.iter().map(|row| row.trim()).collect();
    assert!(
        joined
            .join(" ")
            .contains("bind backlog.runs.collect in keys.toml to collect it"),
        "whole, wrapped under the step: {rows:#?}"
    );
}
