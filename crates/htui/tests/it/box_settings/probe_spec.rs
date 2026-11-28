//! The `probe_spec` topic of `box_settings`.

use super::*;

/// `snapshot` with its stored overlay row's token moved to `at`: the read after another writer.
fn spec_at(snapshot: &BoxesSnapshot, at: DateTime<Utc>) -> BoxesSnapshot {
    let mut later = snapshot.clone();
    later
        .spec
        .stored
        .as_mut()
        .expect("a stored overlay row")
        .updated_at = at;
    later
}

/// `snapshot` with no stored overlay row: the read after another writer cleared it.
fn spec_gone(snapshot: &BoxesSnapshot) -> BoxesSnapshot {
    let mut later = snapshot.clone();
    later.spec.stored = None;
    later
}

/// Empties an editor holding `text` with the cursor at its end, one `backspace` per char.
fn clear_editor(bench: &SectionBench, section: &mut BoxesSection, text: &str) {
    for _ in text.chars() {
        bench.key(section, "backspace");
    }
}

/// The terraform overlay as the editor shows it.
fn terraform_text() -> String {
    serde_json::to_string_pretty(&terraform_spec()).expect("a JSON value prints")
}

/// MOD-51 D6, F-6(c): `s` opens the spec editor over the stored overlay pretty-printed, under the
/// effective spec's line and the title; nothing is sent.
#[tokio::test]
async fn s_opens_the_spec_editor_over_the_pretty_printed_overlay() {
    let (bench, mut section) = bench_with(&snap_of(terraform_store()).await).await;

    assert_eq!(bench.key(&mut section, "s"), Handled::Consumed);
    assert!(section.captures_input(), "the spec editor takes the keys");
    let frame = bench.render_section(&section, 100);
    for expected in [
        "\"terraform\": {",
        "\"kind\": \"path\"",
        "stored overlay, merged into the seed by tool name; blank clears it",
        "probe spec: seed + stored overlay \u{b7} ",
    ] {
        assert!(frame.contains(expected), "`{expected}` in {frame}");
    }
    assert_eq!(
        bench.key_hint(&section),
        "Ctrl+s saves \u{b7} Esc cancels \u{b7} Enter breaks the line \u{b7} blank clears",
        "{frame}"
    );
    assert!(requests(&bench).is_empty(), "opening sends nothing");
}

/// MOD-115 M3 (Definition of ported, item 3): the spec editor's title names no setting key, and
/// it wraps in a narrow body rather than clipping.
#[tokio::test]
async fn the_spec_editor_title_names_no_setting_key_and_wraps() {
    let (bench, mut section) = bench_with(&snap_of(terraform_store()).await).await;
    bench.key(&mut section, "s");
    assert!(section.captures_input(), "the spec editor takes the keys");
    let frame = bench.render_section(&section, 40);
    assert!(
        !frame.contains("box_probe_spec"),
        "no setting key on screen: {frame}"
    );
    for expected in ["stored overlay, merged into the seed by", "blank clears it"] {
        assert!(frame.contains(expected), "`{expected}` in {frame}");
    }
}

/// MOD-51 D6, F-3: the spec is app-wide, so over a read list with no box in it the hint offers
/// `s` and the editor opens; its save expects no row.
#[tokio::test]
async fn s_with_no_box_listed_still_opens_the_spec_editor() {
    let (bench, mut section) = bench_with(&no_boxes().await).await;
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("no box is registered for this user yet"),
        "{frame}"
    );
    assert_eq!(bench.key_hint(&section), "s spec \u{b7} r reload");

    bench.key(&mut section, "s");
    assert!(
        section.captures_input(),
        "the spec editor opens over no box"
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("probe spec: seed \u{b7} "),
        "the spec in force is on screen with no box listed (F-6(c)): {frame}"
    );
    // The spec line is drawn over an empty list in Browse too (review LOW-6), so the editor's own
    // title is what proves the editor is the thing drawn.
    assert!(
        frame.contains("stored overlay, merged into the seed by tool name"),
        "the spec editor is drawn over no box: {frame}"
    );

    bench.paste(&mut section, r#"{"tools": {}}"#);
    bench.key(&mut section, "ctrl-s");
    assert_eq!(
        only_spec(&requests(&bench)),
        (Some(json!({ "tools": {} })), None)
    );
}

/// MOD-51 LOW-6: over a read list with no box in it the body still says what the next probe runs
/// under, so a save over an empty list shows the new source, and an ignored overlay says why.
#[tokio::test]
async fn the_empty_list_shows_the_spec_in_force() {
    let (bench, mut section) = bench_with(&no_boxes().await).await;
    bench.key(&mut section, "s");
    bench.paste(&mut section, "{}");
    bench.key(&mut section, "ctrl-s");
    only_spec(&requests(&bench));
    let mut saved = snap_of(terraform_store()).await;
    saved.boxes.clear();
    bench.reply(&mut section, &StoreReply::Boxes(Box::new(saved)));

    assert!(!section.captures_input(), "the reply closes the editor");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("no box is registered for this user yet"),
        "{frame}"
    );
    assert!(
        frame.contains("probe spec: seed + stored overlay \u{b7} "),
        "the saved overlay is in force: {frame}"
    );

    let store = MemStore::demo();
    store.set_app_setting(spec::SETTING_KEY, json!(42));
    let mut ignored = snap_of(store).await;
    ignored.boxes.clear();
    feed(&bench, &mut section, &ignored);
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("probe spec: seed \u{b7} "), "{frame}");
    assert!(
        frame.contains(spec::SPEC_IGNORED),
        "the ignored overlay's sentence: {frame}"
    );
}

/// MOD-51 D6, F-3: before the first read and over a refused one `s` opens nothing, and the hint
/// offers only `r`.
#[tokio::test]
async fn s_does_nothing_before_the_first_read_or_over_a_refused_read() {
    let bench = SectionBench::new().await;
    let mut section = BoxesSection::new();
    assert_eq!(bench.key(&mut section, "s"), Handled::Consumed);
    assert!(!section.captures_input(), "not read yet");
    assert_eq!(bench.key_hint(&section), "r reload");

    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "boxes",
            message: "store unreachable".to_owned(),
        },
    );
    assert_eq!(bench.key(&mut section, "s"), Handled::Consumed);
    assert!(!section.captures_input(), "a refused read");
    assert_eq!(bench.key_hint(&section), "r reload");
    assert!(requests(&bench).is_empty());
}

/// MOD-51 D6, F-15: `ctrl-s` sends the parsed overlay under the token it opened on, even when
/// the text is unchanged (R-6 needs an unchanged save sent), and the hint says it is saving.
#[tokio::test]
async fn ctrl_s_sends_set_probe_spec_with_the_parsed_overlay_and_the_token() {
    let snapshot = snap_of(terraform_store()).await;
    let token = spec_token(&snapshot);
    let (bench, mut section) = bench_with(&snapshot).await;

    bench.key(&mut section, "s");
    bench.key(&mut section, "ctrl-s");

    assert_eq!(
        only_spec(&requests(&bench)),
        (Some(terraform_spec()), Some(token))
    );
    assert!(section.captures_input(), "open until the reply");
    let hint = bench.key_hint(&section);
    assert!(hint.contains("saving\u{2026}"), "{hint}");
}

/// MOD-51 D6: text that is not JSON is refused on the render side; the editor stays open over it
/// with `serde_json`'s sentence, and nothing is sent.
#[tokio::test]
async fn a_parse_error_keeps_the_spec_editor_open_and_sends_nothing() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "s");
    bench.paste(&mut section, r#"{"tools": "#);
    bench.key(&mut section, "ctrl-s");

    assert!(requests(&bench).is_empty());
    assert!(section.captures_input(), "the editor stays open");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("the overlay is not JSON: "), "{frame}");
    assert!(frame.contains(r#"{"tools":"#), "the text is kept: {frame}");
    assert!(!frame.contains("saving\u{2026}"), "{frame}");
}

/// MOD-51 D6: blank text over no stored row has nothing to clear, so `ctrl-s` closes the editor
/// without a request; whitespace is blank.
#[tokio::test]
async fn blank_over_no_row_closes_the_spec_editor_without_a_request() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "s");
    bench.key(&mut section, "ctrl-s");
    assert!(requests(&bench).is_empty(), "nothing to clear");
    assert!(!section.captures_input(), "back to browse");

    bench.key(&mut section, "s");
    bench.paste(&mut section, "   \n  ");
    bench.key(&mut section, "ctrl-s");
    assert!(requests(&bench).is_empty(), "whitespace is blank");
    assert!(!section.captures_input());
}

/// MOD-51 D6: blank text over a stored row clears it under the token it opened on.
#[tokio::test]
async fn blank_over_a_row_sends_a_clear_under_the_token() {
    let snapshot = snap_of(terraform_store()).await;
    let token = spec_token(&snapshot);
    let (bench, mut section) = bench_with(&snapshot).await;

    bench.key(&mut section, "s");
    clear_editor(&bench, &mut section, &terraform_text());
    bench.key(&mut section, "ctrl-s");

    assert_eq!(only_spec(&requests(&bench)), (None, Some(token)));
}

/// MOD-51 D6, MOD-7 D48: a plain read under an open spec editor replaces the snapshot and leaves
/// the text and the token alone.
#[tokio::test]
async fn a_plain_read_leaves_the_spec_editor_and_its_token_alone() {
    let opened = snap_of(terraform_store()).await;
    let t1 = spec_token(&opened);
    let (bench, mut section) = bench_with(&opened).await;

    bench.key(&mut section, "s");
    clear_editor(&bench, &mut section, &terraform_text());
    bench.paste(&mut section, "{}");
    feed(
        &bench,
        &mut section,
        &spec_at(&opened, t1 + chrono::Duration::seconds(5)),
    );

    assert!(section.captures_input(), "a read closes no editor");
    bench.key(&mut section, "ctrl-s");
    assert_eq!(
        only_spec(&requests(&bench)),
        (Some(json!({})), Some(t1)),
        "the token the editor opened on"
    );
}

/// MOD-51 D6, F-6(a): a spent token keeps the typed text, takes the current row's token (none
/// when the row is gone), and says `ctrl-s` retries.
#[tokio::test]
async fn boxes_stale_over_the_spec_editor_keeps_the_text_and_takes_the_new_token() {
    let opened = snap_of(terraform_store()).await;
    let t2 = spec_token(&opened) + chrono::Duration::seconds(5);
    let (bench, mut section) = bench_with(&opened).await;

    bench.key(&mut section, "s");
    clear_editor(&bench, &mut section, &terraform_text());
    bench.paste(&mut section, r#"{"gpu_vendors": []}"#);
    bench.key(&mut section, "ctrl-s");
    only_spec(&requests(&bench));

    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(spec_at(&opened, t2))),
    );
    assert!(section.captures_input(), "the editor stays open");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(r#"{"gpu_vendors": []}"#),
        "the typed text is kept: {frame}"
    );
    assert!(
        frame.contains("changed elsewhere since you opened it"),
        "{frame}"
    );
    assert!(frame.contains("Ctrl+s retries"), "{frame}");

    bench.key(&mut section, "ctrl-s");
    assert_eq!(
        only_spec(&requests(&bench)),
        (Some(json!({ "gpu_vendors": [] })), Some(t2)),
        "the current row's token"
    );

    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(spec_gone(&opened))),
    );
    assert!(section.captures_input(), "still open over a vanished row");
    bench.key(&mut section, "ctrl-s");
    assert_eq!(
        only_spec(&requests(&bench)),
        (Some(json!({ "gpu_vendors": [] })), None),
        "a gone row is retried as an insert"
    );
}

/// MOD-51 F-4: after the row vanished under the editor there is nothing left to clear, so blank
/// text closes it without a request (the store would refuse a clear with no token).
#[tokio::test]
async fn blank_after_the_row_vanished_closes_without_a_request() {
    let opened = snap_of(terraform_store()).await;
    let token = spec_token(&opened);
    let (bench, mut section) = bench_with(&opened).await;

    bench.key(&mut section, "s");
    clear_editor(&bench, &mut section, &terraform_text());
    bench.key(&mut section, "ctrl-s");
    assert_eq!(only_spec(&requests(&bench)), (None, Some(token)));

    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(spec_gone(&opened))),
    );
    assert!(section.captures_input(), "the stale reply keeps the editor");
    bench.key(&mut section, "ctrl-s");
    assert!(requests(&bench).is_empty(), "nothing left to clear");
    assert!(!section.captures_input(), "back to browse");
}

/// MOD-51 LOW-1 (amended at review: the live token decides the blank rule): an editor opened
/// over no row whose save met a row written meanwhile holds that row's token, so blank text
/// clears it under the token rather than closing.
#[tokio::test]
async fn blank_after_a_stale_reload_over_a_new_row_clears_under_its_token() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    let later = snap_of(terraform_store()).await;
    let token = spec_token(&later);

    bench.key(&mut section, "s");
    type_at(&bench, &mut section, "{}");
    bench.key(&mut section, "ctrl-s");
    assert_eq!(only_spec(&requests(&bench)), (Some(json!({})), None));

    bench.reply(&mut section, &StoreReply::BoxesStale(Box::new(later)));
    assert!(section.captures_input(), "the stale reply keeps the editor");
    clear_editor(&bench, &mut section, "{}");
    bench.key(&mut section, "ctrl-s");
    assert_eq!(
        only_spec(&requests(&bench)),
        (None, Some(token)),
        "the row the stale reply carried is cleared under its token"
    );
}

/// MOD-51 D6: a refused spec save keeps the editor over its text with the worker's sentence and
/// frees the next save.
#[tokio::test]
async fn a_refused_spec_save_keeps_the_editor_and_frees_the_next_save() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    let sentence =
        "constraint violated: box_probe_spec refused: tools: `bin/x` is not a bare tool name";

    bench.key(&mut section, "s");
    bench.paste(
        &mut section,
        r#"{"tools": {"x": {"kind": "path", "names": ["bin/x"]}}}"#,
    );
    bench.key(&mut section, "ctrl-s");
    only_spec(&requests(&bench));
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "set_probe_spec",
            message: sentence.to_owned(),
        },
    );

    assert!(section.captures_input(), "the editor stays open");
    let frame = bench.render_section(&section, 100);
    assert!(words(&frame).contains(sentence), "{frame}");
    assert!(!frame.contains("saving\u{2026}"), "{frame}");
    assert!(frame.contains("bin/x"), "the text is kept: {frame}");

    bench.key(&mut section, "ctrl-s");
    only_spec(&requests(&bench));
}

/// MOD-51 D6, D8: the `Boxes` that answers a spec save closes the editor and says the next `p`
/// re-probes; the section sends no probe itself.
#[tokio::test]
async fn the_reply_to_a_spec_save_closes_the_editor_with_the_reprobe_notice() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "s");
    bench.paste(&mut section, "{}");
    bench.key(&mut section, "ctrl-s");
    only_spec(&requests(&bench));
    bench.reply(
        &mut section,
        &StoreReply::Boxes(Box::new(snap_of(terraform_store()).await)),
    );

    assert!(!section.captures_input(), "the reply closes the editor");
    assert!(requests(&bench).is_empty(), "no probe is sent (D8)");
    let frame = bench.render_section(&section, 100);
    let notice = last_line(&frame);
    assert!(notice.contains("probe spec saved"), "{frame}");
    assert!(notice.contains("re-probes under it"), "{frame}");
    assert!(!frame.contains("saving\u{2026}"), "{frame}");
}

/// MOD-51 D6, F-5: a second spec save while the first is in flight sends nothing, and the notice
/// names the spec request.
#[tokio::test]
async fn a_second_spec_save_while_saving_sends_nothing() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "s");
    bench.paste(&mut section, "{}");
    bench.key(&mut section, "ctrl-s");
    bench.key(&mut section, "ctrl-s");

    only_spec(&requests(&bench));
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still saving the probe spec \u{2014} wait for the store's answer"),
        "{frame}"
    );
}

/// MOD-51 F-5, MOD-7 D56: no editor opens while either write is in flight, and the notice names
/// the write that is.
#[tokio::test]
async fn no_editor_opens_across_the_two_writes() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "s");
    bench.paste(&mut section, "{}");
    bench.key(&mut section, "ctrl-s");
    only_spec(&requests(&bench));
    bench.key(&mut section, "esc");
    for key in ["t", "e", "w", "s"] {
        bench.key(&mut section, key);
        assert!(!section.captures_input(), "{key} opened nothing");
        let frame = bench.render_section(&section, 100);
        assert!(
            frame.contains("still saving the probe spec \u{2014} wait for the store's answer"),
            "{key}: {frame}"
        );
    }
    assert!(requests(&bench).is_empty());

    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    only_edit(&requests(&bench));
    bench.key(&mut section, "esc");
    assert_eq!(bench.key(&mut section, "s"), Handled::Consumed);
    assert!(!section.captures_input(), "s opened nothing");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still saving the box \u{2014} wait for the store's answer"),
        "{frame}"
    );
}

/// MOD-51 F-6(b): a refused read over a spec editor opened over no box keeps the editor on
/// screen under the refusal, since it still takes the keys.
#[tokio::test]
async fn a_refused_read_keeps_the_spec_editor_visible() {
    let (bench, mut section) = bench_with(&no_boxes().await).await;

    bench.key(&mut section, "s");
    bench.paste(&mut section, r#"{"gpu_vendors": []}"#);
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "boxes",
            message: "store unreachable".to_owned(),
        },
    );

    assert!(section.captures_input(), "the editor stays open");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("boxes unavailable: store unreachable"),
        "{frame}"
    );
    assert!(
        frame.contains(r#"{"gpu_vendors": []}"#),
        "the editor is on screen: {frame}"
    );
}

/// MOD-51 D6: a `CONTROL` chord passes through an open spec editor, so `ctrl-c` still quits.
#[tokio::test]
async fn ctrl_c_passes_through_an_open_spec_editor() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "s");
    assert_eq!(bench.key(&mut section, "ctrl-c"), Handled::Pass);
    assert!(section.captures_input(), "the editor is still open");
}
