//! The `editor` topic of `box_settings`.

use super::*;

/// D47: the one read, whatever the scope (boxes are the user's, not the workspace's), and since
/// MOD-179 M2-D2b the code tools' latest versions, from the runtime's cache, and since MOD-128
/// M2 T5 how ready the catalogue's tools are, from its cache too.
#[tokio::test]
async fn activation_asks_for_boxes() {
    let workspaces = MemStore::demo()
        .workspaces()
        .await
        .expect("the memory store never fails");
    assert!(workspaces.len() >= 2, "the fixture has two workspaces");
    let section = BoxesSection::new();

    for workspace in &workspaces[..2] {
        let wanted = section.wants_requests(&Scope::from_workspace(workspace));
        assert!(
            matches!(
                wanted.as_slice(),
                [
                    StoreRequest::Boxes,
                    StoreRequest::ToolVersions { refresh: false },
                    StoreRequest::BundleReadiness { refresh: false }
                ]
            ),
            "one `boxes` read, one cached versions read and one cached readiness read in {}: \
             {wanted:?}",
            workspace.name
        );
    }
}

/// D47, D62: `j` and `k` move between the listed boxes and stop at the ends.
#[tokio::test]
async fn j_and_k_move_the_selection() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes()).await).await;
    let this_box = host_row("DESKTOP-HTUI (this box)");
    let second = host_row("SECOND-BOX");

    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&this_box),
        "the first read selects this box: {frame}"
    );

    assert_eq!(bench.key(&mut section, "j"), Handled::Consumed);
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&this_box),
        "`j` stops at the last box: {frame}"
    );

    bench.key(&mut section, "k");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains(&second), "`k` moves up: {frame}");

    bench.key(&mut section, "k");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&second),
        "`k` stops at the first box: {frame}"
    );

    bench.key(&mut section, "down");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains(&this_box), "`Down` moves down: {frame}");
    assert!(requests(&bench).is_empty(), "moving reads nothing");
}

/// D48: `t` opens the tag editor over the stored list, and `Enter` sends the tags alone.
#[tokio::test]
async fn t_opens_the_tag_editor_prefilled_and_enter_sends_only_the_tags() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    assert_eq!(bench.key(&mut section, "t"), Handled::Consumed);
    assert!(section.captures_input());
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&format!("{:<16}gpu", "declared tags")),
        "the field holds the stored list: {frame}"
    );

    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");

    let (box_id, expected, edit) = only_edit(&requests(&bench));
    assert_eq!(box_id, ids::BOX);
    assert_eq!(expected, 0);
    assert_eq!(tags_of(&edit), Some(vec!["gpu", "vulkan"]));
    assert_eq!(edit.quirks, None, "only the edited field is sent");
}

/// D44, D48: `e` opens the quirks editor; `Enter` breaks the line and `ctrl-s` sends the quirks
/// alone.
#[tokio::test]
async fn e_opens_the_quirks_editor_and_ctrl_s_sends_only_the_quirks() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "e");
    assert!(section.captures_input());
    type_at(&bench, &mut section, "a\nb");
    assert!(requests(&bench).is_empty(), "`Enter` breaks the line");
    bench.key(&mut section, "ctrl-s");

    let (box_id, expected, edit) = only_edit(&requests(&bench));
    assert_eq!(box_id, ids::BOX);
    assert_eq!(expected, 0);
    assert_eq!(edit.quirks.as_deref(), Some("a\nb"));
    assert_eq!(edit.declared_tags, None, "only the edited field is sent");
}

/// D48, D59: unchanged text closes the editor without a write; "unchanged" is the parsed list, so
/// `gpu, gpu` is the list the editor opened on.
#[tokio::test]
async fn unchanged_text_closes_the_editor_without_a_request() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "t");
    bench.key(&mut section, "enter");
    assert!(requests(&bench).is_empty(), "nothing was typed");
    assert!(!section.captures_input(), "back to browse");

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", gpu");
    bench.key(&mut section, "enter");
    assert!(
        requests(&bench).is_empty(),
        "the same list: {:?}",
        names(&requests(&bench))
    );
    assert!(!section.captures_input());

    bench.key(&mut section, "e");
    bench.key(&mut section, "ctrl-s");
    assert!(requests(&bench).is_empty(), "the same quirks");
    assert!(!section.captures_input());
}

/// D42, D48: a tag the rule refuses keeps the editor open over the text and sends nothing.
#[tokio::test]
async fn an_invalid_tag_keeps_the_editor_open_and_sends_nothing() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", Bad Tag");
    bench.key(&mut section, "enter");

    assert!(requests(&bench).is_empty());
    assert!(section.captures_input(), "the editor stays open");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("`Bad Tag`"),
        "the rule's sentence names the tag: {frame}"
    );
}

/// PRD metric "a reconnect does not stale an open editor" (D39, D48), the section half: a plain
/// read that lands under an open editor replaces the list and leaves the text and the token alone.
#[tokio::test]
async fn a_reload_between_open_and_save_keeps_the_editor_token() {
    let opened = demo_at_version(3).await;
    let (bench, mut section) = bench_with(&opened).await;

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    feed(&bench, &mut section, &reconnected(&opened));

    assert!(section.captures_input(), "a read closes no editor");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("gpu, vulkan"),
        "the typed text is kept: {frame}"
    );
    assert!(
        frame.contains("10.0.26300"),
        "the list is the new one: {frame}"
    );

    bench.key(&mut section, "enter");
    let (box_id, expected, edit) = only_edit(&requests(&bench));
    assert_eq!(box_id, ids::BOX);
    assert_eq!(expected, 3, "the token the editor opened on");
    assert_eq!(tags_of(&edit), Some(vec!["gpu", "vulkan"]));
}

/// D48: a spent token keeps the typed text, takes the current row's token and says so; `Enter`
/// retries against it.
#[tokio::test]
async fn boxes_stale_keeps_the_text_takes_the_new_token_and_says_changed_elsewhere() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    only_edit(&requests(&bench));

    let now = demo_at_version(5).await;
    bench.reply(&mut section, &StoreReply::BoxesStale(Box::new(now)));
    assert!(section.captures_input(), "the editor stays open");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("gpu, vulkan"),
        "the typed text is kept: {frame}"
    );
    assert!(
        frame.contains("changed elsewhere since you opened it"),
        "the notice says so: {frame}"
    );

    bench.key(&mut section, "enter");
    let (box_id, expected, edit) = only_edit(&requests(&bench));
    assert_eq!(box_id, ids::BOX);
    assert_eq!(expected, 5, "the current row's token");
    assert_eq!(tags_of(&edit), Some(vec!["gpu", "vulkan"]));
}

/// D48: a stale snapshot without the edited box closes the editor as deleted elsewhere; with no
/// editor open, a stale snapshot says nothing was written.
#[tokio::test]
async fn a_stale_snapshot_without_the_box_closes_the_editor() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes()).await).await;
    let mut without = snap_of(two_boxes()).await;
    without.boxes.retain(|record| record.row.id != ids::BOX);

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    let _ = requests(&bench);
    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(without.clone())),
    );

    assert!(!section.captures_input(), "the editor closed");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("deleted elsewhere"), "{frame}");

    bench.reply(&mut section, &StoreReply::BoxesStale(Box::new(without)));
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("changed elsewhere; nothing was written"),
        "no editor to retry from: {frame}"
    );
}

/// D56: the `Boxes` that answers the section's own save closes the editor and clears the notice.
#[tokio::test]
async fn the_reply_to_a_save_closes_the_editor() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    let browse = last_line(&bench.render_section(&section, 100)).to_owned();

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    only_edit(&requests(&bench));
    feed(&bench, &mut section, &demo_at_version(1).await);

    assert!(
        !section.captures_input(),
        "the reply to a save closes the editor"
    );
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        last_line(&frame),
        browse,
        "no notice under the hint: {frame}"
    );
}

/// D56: a second save while the first is in flight sends nothing and says so.
#[tokio::test]
async fn a_second_save_while_saving_sends_nothing() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    bench.key(&mut section, "enter");

    only_edit(&requests(&bench));
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still saving the box \u{2014} wait for the store's answer"),
        "{frame}"
    );
}

/// §6.4: a refused save keeps the editor over its text, says why, and frees the next save; an
/// offline refusal is never followed by a `Boxes` that would clear `busy` instead.
#[tokio::test]
async fn a_refused_save_keeps_the_editor_and_frees_the_next_save() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    only_edit(&requests(&bench));
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "edit_box",
            message: "store unreachable".to_owned(),
        },
    );

    assert!(section.captures_input(), "the editor stays open");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("store unreachable"), "{frame}");
    assert!(!frame.contains("saving\u{2026}"), "{frame}");
    assert!(frame.contains("gpu, vulkan"), "{frame}");

    bench.key(&mut section, "enter");
    let (_, expected, _) = only_edit(&requests(&bench));
    assert_eq!(expected, 0);
    let frame = bench.render_section(&section, 100);
    assert!(
        !frame.contains("still saving the box \u{2014} wait for the store's answer"),
        "{frame}"
    );
}

/// D56 (the kinds section's `blocked`): no editor opens while a save is in flight, because that
/// save's reply closes whatever editor is open and would take the new one's text with it.
#[tokio::test]
async fn no_editor_opens_while_a_save_is_in_flight() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    only_edit(&requests(&bench));
    bench.key(&mut section, "esc");
    bench.key(&mut section, "e");

    assert!(!section.captures_input(), "no editor opened");
    assert!(requests(&bench).is_empty());
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still saving the box \u{2014} wait for the store's answer"),
        "{frame}"
    );
}

/// OQ-16: over the quirks editor `Enter` breaks the line, so the stale notice names `ctrl-s` as
/// the retry, and it is still drawn as an error.
#[tokio::test]
async fn a_stale_reply_over_the_quirks_editor_names_ctrl_s() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "no admin rights");
    bench.key(&mut section, "ctrl-s");
    only_edit(&requests(&bench));
    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(demo_at_version(5).await)),
    );

    assert!(section.captures_input(), "the editor stays open");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("changed elsewhere since you opened it"),
        "{frame}"
    );
    assert!(frame.contains("Ctrl+s retries"), "{frame}");
    assert!(!frame.contains("Enter retries"), "{frame}");

    bench.key(&mut section, "ctrl-s");
    let (_, expected, edit) = only_edit(&requests(&bench));
    assert_eq!(expected, 5, "the current row's token");
    assert_eq!(edit.quirks.as_deref(), Some("no admin rights"));
}

/// A refused read over an open editor leaves the editor on screen under the refusal, since it
/// still takes the keys; in Browse, `t`/`e`/`p`/`w`/`s` do nothing over a list the read did
/// not confirm (MOD-51 F-3 for `s`).
#[tokio::test]
async fn a_refused_read_keeps_an_open_editor_visible_and_blocks_new_ones() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    let refused = StoreReply::Failed {
        request: "boxes",
        message: "store unreachable".to_owned(),
    };

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.reply(&mut section, &refused);
    assert!(section.captures_input(), "the editor stays open");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("boxes unavailable: store unreachable"),
        "{frame}"
    );
    assert!(
        frame.contains("gpu, vulkan"),
        "the editor is on screen: {frame}"
    );

    bench.key(&mut section, "esc");
    for key in ["t", "e", "p", "w", "s"] {
        bench.key(&mut section, key);
        assert!(!section.captures_input(), "{key} opened nothing");
    }
    assert!(requests(&bench).is_empty());
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("boxes unavailable: store unreachable"),
        "{frame}"
    );
    assert!(!frame.contains("gpu, vulkan"), "{frame}");
}

/// D49: `p` on this box sends milestone 1's `ProbeBox`, and the hint says a probe is running.
#[tokio::test]
async fn p_on_this_box_sends_probe_box() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes()).await).await;

    assert_eq!(bench.key(&mut section, "p"), Handled::Consumed);

    assert_eq!(names(&requests(&bench)), ["probe_box"]);
    let hint = bench.key_hint(&section);
    assert!(hint.contains("probing\u{2026}"), "{hint}");
}

/// One `ProbeBox` in flight: a second `p` sends nothing, because a second request would
/// supersede the first's seq and drop its `BoxProbed` (and so the re-read) at the shell.
#[tokio::test]
async fn p_while_probing_sends_nothing() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes()).await).await;
    bench.key(&mut section, "p");
    assert_eq!(names(&requests(&bench)), ["probe_box"]);

    assert_eq!(bench.key(&mut section, "p"), Handled::Consumed);

    assert!(requests(&bench).is_empty());
    let frame = bench.render_section(&section, 100);
    let hint = bench.key_hint(&section);
    assert!(hint.contains("probing\u{2026}"), "{hint}");
    assert!(
        frame.contains("a box probe is running on this box"),
        "{frame}"
    );

    bench.reply(
        &mut section,
        &StoreReply::BoxProbed(BoxProbeReport::default()),
    );
    assert_eq!(names(&requests(&bench)), ["boxes"]);
}

/// PRD D4: the probe runs on this box only; on another box `p` sends nothing and says why.
#[tokio::test]
async fn p_on_another_box_sends_nothing_and_says_why() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes()).await).await;

    bench.key(&mut section, "k");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains(&host_row("SECOND-BOX")), "{frame}");
    assert_eq!(bench.key(&mut section, "p"), Handled::Consumed);

    assert!(requests(&bench).is_empty());
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("the probe runs on this box only"), "{frame}");
}

/// D49: a probe's report carries counts, not rows, so the section reads the boxes again.
#[tokio::test]
async fn a_box_probed_reply_asks_for_boxes_again() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "p");
    let _ = requests(&bench);

    bench.reply(
        &mut section,
        &StoreReply::BoxProbed(BoxProbeReport::default()),
    );

    assert_eq!(names(&requests(&bench)), ["boxes"]);
    let frame = bench.render_section(&section, 100);
    assert!(
        !frame.contains("probing\u{2026}"),
        "the probe is over: {frame}"
    );
}

/// D49: a refused probe lands on the section's notice line.
#[tokio::test]
async fn a_failed_probe_box_lands_on_the_notice_line() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "p");
    let _ = requests(&bench);

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "probe_box",
            message: "a box probe is already running".to_owned(),
        },
    );

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("a box probe is already running"), "{frame}");
    assert!(!frame.contains("probing\u{2026}"), "{frame}");
}

/// D47: the section takes typed text exactly while an editor is open, and a save in flight keeps
/// it open until the reply.
#[tokio::test]
async fn the_section_captures_input_only_while_an_editor_is_open() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    assert!(!section.captures_input(), "browse");
    bench.key(&mut section, "t");
    assert!(section.captures_input(), "the tag editor");
    bench.key(&mut section, "esc");
    assert!(!section.captures_input(), "`Esc` cancels");
    bench.key(&mut section, "e");
    assert!(section.captures_input(), "the quirks editor");
    type_at(&bench, &mut section, "x");
    bench.key(&mut section, "ctrl-s");
    only_edit(&requests(&bench));
    assert!(section.captures_input(), "open until the reply");
}

/// OQ-16: a `CONTROL` chord passes through an open quirks editor, so the global `ctrl-c` binding
/// (MOD-52) quits from it. The quit itself is pinned in `tests/hierarchy.rs`.
#[tokio::test]
async fn ctrl_c_passes_through_an_open_quirks_editor() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "e");
    assert_eq!(bench.key(&mut section, "ctrl-c"), Handled::Pass);
    assert!(section.captures_input(), "the editor is still open");
}

/// MOD-67 M3 (D10, D14): `[settings.boxes] reload = "f5"` is a narrower override of the shared
/// `common.reload`. Boxes reloads on `F5`, not on `r`, and its hint says so; the Prompt section
/// beside it still reloads on `r`, because the override row lives in boxes' stack alone.
#[tokio::test]
async fn a_boxes_reload_override_moves_boxes_alone() {
    let keys = htui::keys::load_str("version = 1\n[settings.boxes]\nreload = \"f5\"\n")
        .expect("the key file loads");
    let mut harness = Harness::over(MemStore::demo())
        .with_keys(keys)
        .with_tab(Box::new(SettingsTab::with_sections(vec![
            Box::new(BoxesSection::new()),
            Box::new(PromptSection::new()),
        ])));
    harness.settle().await;

    let frame = harness.render();
    assert!(frame.contains(" Boxes "), "{frame}");
    assert!(
        frame.contains("\u{b7} F5 reload"),
        "the hint names F5: {frame}"
    );
    assert!(!frame.contains("r reload"), "{frame}");

    harness.key("r");
    assert_eq!(harness.queued(), 0, "`r` is not boxes' reload any more");
    harness.key("f5");
    // MOD-179 M2-D2b: and the code tools' latest versions, from the cache; MOD-128 M2 T5: and
    // how ready they are.
    assert_eq!(
        harness.queued(),
        3,
        "`F5` reads the boxes, the versions and the readiness"
    );
    harness.settle().await;

    harness.key("l");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains("e edit \u{b7} r reload"),
        "Prompt's hint is unchanged: {frame}"
    );
    harness.key("f5");
    assert_eq!(harness.queued(), 0, "`F5` is boxes' alone");
    harness.key("r");
    assert_eq!(harness.queued(), 1, "Prompt still reloads on `r`");
}

/// MOD-67 M3 (D13), M4 (D6): a rebound `form.save` saves the quirks editor under its new chord
/// and the hint names it; the `TextArea` passes `ctrl-s` like every chord, so `ctrl-s` saves only
/// while it is `form.save`'s chord (the defaults).
#[tokio::test]
async fn a_rebound_save_saves_the_quirks_editor_and_ctrl_s_no_longer_does() {
    let keys = htui::keys::load_str("version = 1\n[form]\nsave = \"ctrl-x\"\n")
        .expect("the key file loads");
    let bench = SectionBench::new().await.with_keys(keys);
    let mut section = BoxesSection::new();
    feed(&bench, &mut section, &snap_of(MemStore::demo()).await);

    bench.key(&mut section, "e");
    let hint = bench.key_hint(&section);
    assert!(
        hint.contains("Ctrl+x saves \u{b7} Esc cancels \u{b7} Enter breaks the line"),
        "{hint}"
    );
    type_at(&bench, &mut section, "x");
    let typed = bench.render_section(&section, 100);
    bench.key(&mut section, "ctrl-s");
    assert!(requests(&bench).is_empty(), "`ctrl-s` sends nothing");
    assert_eq!(
        bench.render_section(&section, 100),
        typed,
        "`ctrl-s` typed nothing and the draft is kept"
    );
    assert_eq!(bench.key(&mut section, "ctrl-x"), Handled::Consumed);
    only_edit(&requests(&bench));

    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "x");
    bench.key(&mut section, "ctrl-s");
    only_edit(&requests(&bench));
}

/// MOD-67 M3 (ANA-26 §2.6 defect 1): a browse key is a chord, modifiers included, so `ctrl-s`
/// opens no spec editor and `ctrl-t`, `ctrl-e`, `ctrl-p`, `ctrl-r` do nothing; at the executor
/// question `alt-y` writes nothing. A modal mode passes CONTROL, ALT and function keys to the
/// shell (`F1` is help) and swallows every other unused key.
#[tokio::test]
async fn modifier_chords_are_not_their_letters_in_boxes() {
    let (bench, mut section) = bench_with(&demo_at_version(3).await).await;

    for chord in ["ctrl-s", "ctrl-t", "ctrl-e", "alt-w", "ctrl-p", "ctrl-r"] {
        assert_eq!(bench.key(&mut section, chord), Handled::Pass, "`{chord}`");
        assert!(!section.captures_input(), "`{chord}` opens nothing");
    }
    assert!(bench.drained().is_empty(), "nothing probed or read");

    assert_eq!(bench.key(&mut section, "w"), Handled::Consumed);
    assert_eq!(bench.key(&mut section, "alt-y"), Handled::Pass);
    assert!(section.captures_input(), "`alt-y` answers nothing");
    assert!(requests(&bench).is_empty(), "and writes nothing");
    assert_eq!(bench.key(&mut section, "f1"), Handled::Pass, "help is F1");
    assert_eq!(
        bench.key(&mut section, "q"),
        Handled::Consumed,
        "`q` is swallowed"
    );
    assert_eq!(bench.key(&mut section, "n"), Handled::Consumed);
    assert!(!section.captures_input(), "`n` closed the question");

    bench.key(&mut section, "e");
    assert_eq!(bench.key(&mut section, "f1"), Handled::Pass, "help is F1");
    assert!(section.captures_input(), "the quirks editor is still open");
    bench.key(&mut section, "esc");

    bench.key(&mut section, "t");
    assert_eq!(
        bench.key(&mut section, "tab"),
        Handled::Consumed,
        "the tab stays"
    );
    assert_eq!(bench.key(&mut section, "f1"), Handled::Pass, "help is F1");
    assert!(section.captures_input(), "the tags editor is still open");
}
