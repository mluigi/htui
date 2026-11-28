//! The `stale_replies` topic of `prompt_settings`.

use super::*;

/// D14/PRD D8: a compare-and-set miss keeps the typed text, takes the reloaded token, and retries
/// only on a second `Enter`.
#[tokio::test]
async fn a_stale_reply_keeps_the_text_and_retakes_the_token() {
    let backend = demo();
    let seeded = applied(
        &backend,
        set_app(SettingKey::TokenBudget, json!(5_000), None),
    )
    .await;
    let first = app_token(&seeded, SettingKey::TokenBudget);
    let (bench, mut section) = bench_from(&seeded).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));

    bench.key(&mut section, "e");
    clear_field(&bench, &mut section);
    type_at(&bench, &mut section, "7000");
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    // Somebody else writes the row while the first `Enter` is out.
    let moved = applied(
        &backend,
        set_app(SettingKey::TokenBudget, json!(6_000), Some(first)),
    )
    .await;
    let second = app_token(&moved, SettingKey::TokenBudget);
    bench.reply(
        &mut section,
        &StoreReply::PromptSettingsStale(Box::new(moved)),
    );
    let _ = bench.drained();

    assert!(section.captures_input(), "the editor is still open");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_of(&frame, SettingKey::TokenBudget),
        "7000",
        "the typed text survives, on the row it edits: {frame}"
    );
    assert!(
        flat(&frame).contains("now 6000 | 6000 (app setting) tokens"),
        "and what the reload brought is under it: {frame}"
    );
    assert!(
        frame.contains("changed elsewhere since you opened it"),
        "{frame}"
    );
    insta::assert_snapshot!("stale", frame);

    bench.key(&mut section, "enter");
    let asked = bench.drained();
    let [
        Action::Store(StoreRequest::SetSetting {
            value, expected, ..
        }),
    ] = asked.as_slice()
    else {
        panic!("the retry is one write: {asked:?}");
    };
    assert_eq!(*value, json!(7_000), "the text is what is retried");
    assert_eq!(*expected, Some(second), "against the reloaded token");
}

/// B-5: an `App` row that is gone from the reload leaves the editor with no token at all, so the
/// next set passes `expected: None` rather than a dead one.
#[tokio::test]
async fn a_stale_reply_over_a_cleared_app_row_passes_no_token() {
    let backend = demo();
    let seeded = applied(
        &backend,
        set_app(SettingKey::TokenBudget, json!(5_000), None),
    )
    .await;
    let token = app_token(&seeded, SettingKey::TokenBudget);
    let (bench, mut section) = bench_from(&seeded).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));

    bench.key(&mut section, "e");
    clear_field(&bench, &mut section);
    type_at(&bench, &mut section, "7000");
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    let cleared = applied(
        &backend,
        StoreRequest::ClearSetting {
            scope: vulkan_scope(),
            rung: SettingRung::App,
            key: SettingKey::TokenBudget,
            expected: token,
        },
    )
    .await;
    bench.reply(
        &mut section,
        &StoreReply::PromptSettingsStale(Box::new(cleared)),
    );
    let _ = bench.drained();

    bench.key(&mut section, "enter");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::SetSetting { expected, .. })] = asked.as_slice() else {
        panic!("the retry is one write: {asked:?}");
    };
    assert_eq!(*expected, None, "no row means `expected: None` (D4, F-2)");
}

/// A project that is gone from the reload has nothing left to retry against: the editor closes and
/// says so.
#[tokio::test]
async fn a_stale_reply_for_a_vanished_project_closes_the_editor() {
    let (bench, mut section, snapshot) = bench_with(&demo()).await;
    move_to(&bench, &mut section, project_row(SettingKey::UpstreamHops));
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "1");
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    let mut gone = snapshot.clone();
    gone.projects.clear();
    bench.reply(
        &mut section,
        &StoreReply::PromptSettingsStale(Box::new(gone)),
    );

    assert!(!section.captures_input(), "the editor went with the row");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("deleted elsewhere \u{2014} the editor was closed"),
        "{frame}"
    );
}

/// M4's H-9 residue, inherited with the sentence: a miss with no editor open cannot say "Enter
/// retries", so it says what did not happen instead.
#[tokio::test]
async fn a_stale_reply_with_no_editor_open_says_nothing_was_written() {
    let (bench, mut section, snapshot) = bench_with(&demo()).await;

    bench.reply(
        &mut section,
        &StoreReply::PromptSettingsStale(Box::new(snapshot)),
    );

    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("changed elsewhere; nothing was written"),
        "{frame}"
    );
}

/// D11: every bound is the store's, and its sentence reaches the editor verbatim.
#[tokio::test]
async fn a_failed_write_shows_the_seams_sentence_verbatim() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "0");
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    let message = "`token_budget` = 0 is outside 1..=9223372036854775807 tokens";
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "set_setting",
            message: message.to_owned(),
        },
    );

    assert!(
        section.captures_input(),
        "the editor stays open over its text"
    );
    let errors = error_text(&bench, &section, 100);
    assert!(
        errors.iter().any(|line| line.contains("is outside 1..=")),
        "the seam's own sentence: {errors:?}"
    );

    // `busy` was cleared with the refusal, so a corrected value goes out on the next `Enter`.
    clear_field(&bench, &mut section);
    type_at(&bench, &mut section, "1");
    bench.key(&mut section, "enter");
    assert_eq!(bench.drained().len(), 1, "the retry is not blocked");
}

/// The same claim as above, with nobody authoring the sentence.
///
/// The case above hands the section a hand-written `Failed`, so a drift in `validate`'s wording
/// would break no test at all: it pins the section's *handling*, not the seam's words. Here the
/// only thing typed is `0`, and the sentence on screen is whatever `validate` wrote, carried by
/// `set_setting` through `store_worker::serve` to the section and into the frame. Nothing in this
/// test spells any part of it but the fragment that must survive the trip.
#[tokio::test]
async fn the_seams_sentence_reaches_the_screen_with_nobody_writing_it_down() {
    let mut harness = prompt_over(MemStore::demo()).await;
    for _ in 0..app_row(SettingKey::TokenBudget) {
        harness.key("j");
    }

    harness.key("e");
    harness.key("0");
    harness.key("enter");
    harness.settle().await;

    let frame = harness.render();
    // The shell echoes `{request}: {message}` on the status line under the block, and that line
    // proves only that the worker answered. What this case is about is the line *inside* the
    // Settings block: the section's own hint row, carrying a sentence it never composed.
    let echo = format!("{}: ", REQUEST_NAMES[1]);
    let inside: Vec<String> = shell_error_text(&mut harness)
        .into_iter()
        .filter(|line| !line.starts_with(&echo))
        .collect();
    assert!(
        inside.iter().any(|line| line.contains("is outside 1..=")),
        "the section's own hint carries the store's range refusal, in the error colour: \
         {inside:?}\n{frame}"
    );
    assert_eq!(
        field_of(&frame, SettingKey::TokenBudget),
        "0",
        "the editor is still open over the text that was refused: {frame}"
    );
}

/// One write of a kind in flight at a time (D14): the staleness index keeps only the newest
/// request of a variant, so two racing writes would lose the reply about the one that landed.
#[tokio::test]
async fn a_second_write_while_one_is_in_flight_is_refused() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "4000");

    bench.key(&mut section, "enter");
    bench.key(&mut section, "enter");

    assert_eq!(bench.drained().len(), 1, "the second `Enter` asks nothing");
    let errors = error_text(&bench, &section, 100);
    assert!(
        errors
            .iter()
            .any(|line| line
                .contains("still saving the setting \u{2014} wait for the store's answer")),
        "the write is named in words, not by its request name (MOD-83): {errors:?}"
    );
}
