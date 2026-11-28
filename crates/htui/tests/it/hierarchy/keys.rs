//! The `keys` topic of `hierarchy`.

use super::*;

/// MOD-80 review L1, MOD-115 M3: the rows a section drew in the kit's selection band, as
/// `(y, text)`: the `▌` gutter in the tab's accent at column 0, then the row black on cyan over
/// the whole width so no span's own colour shows through the cursor.
fn selected_rows(buffer: &Buffer) -> Vec<(u16, String)> {
    let selected = Theme::default().selected;
    let accent = Theme::default().tab_accent("settings");
    let (fg, bg) = (
        selected.fg.expect("selected has a foreground"),
        selected.bg.expect("selected has a background"),
    );
    (0..buffer.area.height)
        .filter(|y| buffer[(1, *y)].bg == bg)
        .map(|y| {
            let gutter = &buffer[(0, y)];
            assert_eq!(gutter.symbol(), "\u{258c}", "the gutter marks row {y}");
            assert_eq!(gutter.fg, accent.fg.unwrap_or(Color::Reset), "row {y}");
            let text: String = (1..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_owned();
            for x in 1..buffer.area.width {
                let cell = &buffer[(x, y)];
                assert_eq!((cell.fg, cell.bg), (fg, bg), "{text:?} at x = {x}");
            }
            (y, text)
        })
        .collect()
}

/// MOD-80 review L1: the Hierarchy cursor row is drawn in the selection band, as Connection's is.
#[tokio::test]
async fn the_cursor_row_is_drawn_selected() {
    let bench = SectionBench::new().await;
    let mut section = homed();
    let backend = demo();
    let opened = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    bench.reply(&mut section, &StoreReply::Hierarchy(Some(Box::new(opened))));
    let _ = bench.drained();
    let first = selected_rows(&drawn(&bench, &section, 100));
    assert_eq!(first.len(), 1, "{first:?}");
    bench.key(&mut section, "j");
    let second = selected_rows(&drawn(&bench, &section, 100));
    assert_eq!(second.len(), 1, "{second:?}");
    assert_eq!(second[0].0, first[0].0 + 1, "the cursor moved one row");
}

/// ANA-26 §2.6 defect 1 (MOD-67 D14): `ctrl-d` on a project is not `d`. It used to open the delete
/// count, because Browse matched `key.code` alone; the other browse letters with `CONTROL` held
/// open, send or move nothing either.
#[tokio::test]
async fn ctrl_d_in_browse_deletes_nothing() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    bench.key(&mut section, "j");

    assert_eq!(bench.key(&mut section, "ctrl-d"), Handled::Pass);
    assert!(!section.captures_input(), "no delete was started");
    assert!(
        bench.drained().is_empty(),
        "no `DeleteReach` went out for a `ctrl-d`"
    );
    assert!(
        !bench
            .render_section(&section, 100)
            .contains("counting rows"),
        "the count never started"
    );

    for chord in ["ctrl-n", "ctrl-e", "ctrl-p", "ctrl-b", "ctrl-r", "ctrl-k"] {
        assert_eq!(bench.key(&mut section, chord), Handled::Pass, "{chord}");
        assert!(!section.captures_input(), "{chord} opened nothing");
        assert!(bench.drained().is_empty(), "{chord} asked nothing");
    }
    let rows = selected_rows(&drawn(&bench, &section, 100));
    assert!(
        rows.len() == 1 && rows[0].1.contains("vulkan-tutorials"),
        "`ctrl-k` did not move the cursor off the project: {rows:?}"
    );
}

/// ANA-26 §6.6 (MOD-67 D14): `Down` and `Up` move the list, as `j` and `k` do.
#[tokio::test]
async fn down_and_up_move_the_list() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    let first = selected_rows(&drawn(&bench, &section, 100));

    assert_eq!(bench.key(&mut section, "down"), Handled::Consumed);
    let second = selected_rows(&drawn(&bench, &section, 100));
    assert_eq!(second[0].0, first[0].0 + 1, "`Down` moved one row down");
    assert!(second[0].1.contains("vulkan-tutorials"), "{second:?}");

    assert_eq!(bench.key(&mut section, "up"), Handled::Consumed);
    assert_eq!(
        selected_rows(&drawn(&bench, &section, 100)),
        first,
        "`Up` moved back"
    );
}

/// MOD-67 M3 `VIEW_DEFAULTS`: the editor moves its focus on `Down` and `Up` as on `Tab` and
/// `Shift+Tab`, and the field typed into is the focused one.
#[tokio::test]
async fn the_editor_moves_focus_on_down_and_up() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "n");

    assert_eq!(bench.key(&mut section, "down"), Handled::Consumed);
    type_at(&bench, &mut section, "git@x");
    assert_eq!(bench.key(&mut section, "up"), Handled::Consumed);
    type_at(&bench, &mut section, "alpha");

    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_value(&frame, "name").as_deref(),
        Some("alpha"),
        "{frame}"
    );
    assert_eq!(
        field_value(&frame, "remote url").as_deref(),
        Some("git@x"),
        "{frame}"
    );
}

/// MOD-67 D5: `F1` reaches help from inside the editor (the modal global layer admits function
/// keys), while `?` is a letter of the field.
#[tokio::test]
async fn f1_opens_help_from_the_editor() {
    let mut harness = hierarchy_over(MemStore::demo()).await;
    harness.key("j");
    harness.key("n");
    harness.settle().await;
    harness.key("?");
    let frame = harness.render();
    assert!(
        frame.lines().any(
            |line| line.contains("\u{258c}name") && line.split_whitespace().nth(1) == Some("?")
        ),
        "{frame}"
    );
    assert!(!frame.contains("closes this box"), "{frame}");

    harness.key("f1");
    let frame = harness.render();
    assert!(frame.contains("F1 closes this box"), "{frame}");
    assert!(frame.contains("Hierarchy: Tab/Down next field"), "{frame}");
}

/// MOD-67 D14, one rebinding per lane: `[settings.hierarchy] infer = "I"` makes `I` infer, leaves
/// `i` inert, and the hint row follows.
#[tokio::test]
async fn a_rebound_infer_acts_on_its_new_chord_and_the_hint_follows() {
    let keys = || {
        htui::keys::load_str("version = 1\n[settings.hierarchy]\ninfer = \"I\"\n")
            .expect("the key file loads")
    };
    let mut harness = hierarchy_over(MemStore::demo()).await.with_keys(keys());
    let frame = harness.render();
    // MOD-163 D20: `m memory` followed `infer` in the hint; MOD-147 M3 D9 puts `o documents`
    // between them.
    assert!(
        frame.contains("b path \u{b7} I infer \u{b7} o documents"),
        "{frame}"
    );

    let bench = SectionBench::new().await.with_keys(keys());
    let mut section = bench_over_demo(&bench).await;
    assert_eq!(bench.key(&mut section, "i"), Handled::Pass);
    assert!(bench.drained().is_empty(), "`i` is unbound now");
    bench.key(&mut section, "I");
    assert_eq!(
        inferences(&bench.drained()),
        vec![ids::WORKSPACE_GRAPHICS],
        "`I` infers the scope's workspace"
    );
}

/// MOD-67 M3 R1 (L2): the warning's own sentence names no key, so a rebound `confirm.yes` cannot
/// leave it saying `y`; the hint row under it names the chord that continues.
#[tokio::test]
async fn a_rebound_yes_is_the_one_key_the_warning_names() {
    let keys = htui::keys::load_str("version = 1\n[settings.hierarchy]\nyes = \"Y\"\n")
        .expect("the key file loads");
    let mut harness = hierarchy_over(MemStore::demo()).await.with_keys(keys);
    harness.key("j");
    harness.key("d");
    harness.settle().await;

    let frame = harness.render();
    assert!(frame.contains("Nothing here can be undone."), "{frame}");
    assert!(
        frame.contains("Y continue"),
        "the hint names the rebound chord: {frame}"
    );
    assert!(
        !frame.contains("`y` to continue"),
        "no sentence names the default chord: {frame}"
    );

    harness.key("Y");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains("Enter confirm"),
        "`Y` continued to the typed stage: {frame}"
    );
}

/// MOD-67 M6 D3: `[picker] open = "o"` and `parent = "u"` move the picker on their new chords,
/// `Enter` lists nothing any more, and the popup's hint names the new keys.
#[tokio::test]
async fn a_rebound_picker_key_opens_a_directory() {
    let bench = SectionBench::new()
        .await
        .with_keys(keys_from("[picker]\nopen = \"o\"\nparent = \"u\"\n"));
    let backend = demo();
    let tree = with_root(tree_with_two_repos(&backend).await, "/work");
    let mut section = picker_section(&bench, tree, Some("/home/u"));

    // Workspace, project, `alpha`.
    bench.key(&mut section, "j");
    bench.key(&mut section, "j");
    bench.key(&mut section, "b");
    assert_eq!(listings(&bench.drained()), [("/work".to_owned(), false)]);
    bench.reply(&mut section, &dirs("/work", &[("core", false)], 0));

    bench.key(&mut section, "o");
    assert_eq!(
        listings(&bench.drained()),
        [("/work/core".to_owned(), false)]
    );
    bench.reply(&mut section, &dirs("/work/core", &[("src", false)], 0));
    bench.key(&mut section, "u");
    assert_eq!(listings(&bench.drained()), [("/work".to_owned(), false)]);
    bench.reply(&mut section, &dirs("/work", &[("core", false)], 0));

    assert_eq!(bench.key(&mut section, "enter"), Handled::Consumed);
    assert!(bench.drained().is_empty(), "`Enter` opens nothing now");
    assert!(section.captures_input(), "the picker is still open");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("o open \u{b7} u up"), "{frame}");
}

/// MOD-67 M6 D4, MOD-116 M3 D17: `[workspaces] new = "W"`: with no workspace the rows pane and
/// the refusal both name `W` on the Workspaces tab; neither `W` nor `N` opens anything here.
#[tokio::test]
async fn a_rebound_workspaces_new_key_is_the_one_the_empty_tree_names() {
    let bench = SectionBench::new()
        .await
        .with_keys(keys_from("[workspaces]\nnew = \"W\"\n"));
    let mut section = homed();
    bench.reply(&mut section, &StoreReply::Hierarchy(None));
    let _ = bench.drained();

    bench.key(&mut section, "e");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("no workspace \u{2014} `W` on the Workspaces tab creates one"),
        "the refusal names `W`: {frame}"
    );
    assert_eq!(
        frame
            .matches("`W` on the Workspaces tab creates one")
            .count(),
        2,
        "the rows pane's next step and the refusal name `W`: {frame}"
    );
    assert!(!frame.contains("`N`"), "{frame}");

    for key in ["N", "W"] {
        assert_eq!(bench.key(&mut section, key), Handled::Pass, "{key}");
        assert!(!section.captures_input(), "`{key}` opens nothing here");
        assert!(bench.drained().is_empty(), "`{key}` asks nothing");
    }
}

/// MOD-67 M6 D4: `[settings.hierarchy] primary = "P"`: a `HierarchyStale` answering `P` says to
/// press `P` again.
#[tokio::test]
async fn a_rebound_primary_key_is_named_after_a_stale_write() {
    let bench = SectionBench::new()
        .await
        .with_keys(keys_from("[settings.hierarchy]\nprimary = \"P\"\n"));
    let backend = demo();
    let tree = tree_with_two_repos(&backend).await;
    let mut section = picker_section(&bench, tree.clone(), None);

    // Workspace, project, `alpha`, `beta`.
    for _ in 0..3 {
        bench.key(&mut section, "j");
    }
    bench.key(&mut section, "P");
    let emitted = bench.drained();
    assert!(
        matches!(
            emitted.as_slice(),
            [Action::Store(StoreRequest::UpdateRepo { .. })]
        ),
        "`P` moves the primary: {emitted:?}"
    );
    bench.reply(&mut section, &StoreReply::HierarchyStale(Box::new(tree)));

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("reloaded; press P again"), "{frame}");
    assert!(!frame.contains("press p again"), "{frame}");
}

/// MOD-49 D15 through the picker's stack (MOD-67 M6 D3): `q` is no picker key and is swallowed,
/// so the app keeps running with the picker open; `F1` passes to the shell, whose help box lists
/// the picker's keys.
#[tokio::test]
async fn f1_over_the_picker_opens_help_and_q_does_not_quit() {
    let store = MemStore::demo();
    let _ = create_repo(&Backend::memory(store.clone()), "alpha", None).await;
    let mut harness = hierarchy_over(store).await;
    harness.key("j");
    harness.key("j");
    harness.key("b");
    harness.settle().await;
    assert!(harness.render().contains("j/k move"), "the picker is open");

    harness.key("q");
    harness.settle().await;
    assert!(!harness.app().should_quit, "`q` can't quit mid-pick");
    let frame = harness.render();
    assert!(
        frame.contains("j/k move"),
        "the picker is still open: {frame}"
    );

    harness.key("f1");
    let frame = harness.render();
    assert!(frame.contains("F1 closes this box"), "{frame}");
    assert!(frame.contains("Picker: Enter/l open directory"), "{frame}");

    harness.key("f1");
    let frame = harness.render();
    assert!(!frame.contains("F1 closes this box"), "{frame}");
    assert!(
        frame.contains("j/k move"),
        "the picker is still open: {frame}"
    );
}

// -------------------------------------------------------------------------------------------
// MOD-115 M3 (lane L-hier): the section on the kit. The tree is a `kit::list`, the editor a
// `kit::form`, the notices `kit::text` lines and the empty states `kit::empty` with a next step;
// the picker is a `kit::modal` over a `kit::list`; every hint and every sentence that names a key
// reads it from the keys in force.
// -------------------------------------------------------------------------------------------

/// `field.submit` and `field.cancel` moved (MOD-115 M3 C6): the editor's `Enter` and `Esc`.
const FIELD_REBOUND: &str = "version = 2\n[field]\nsubmit = [\"ctrl-t\"]\ncancel = [\"ctrl-o\"]\n";

/// `keys` loaded, or a panic naming the file.
fn rebound(file: &str) -> htui::keys::Keys {
    htui::keys::load_str(file).expect("the key file loads")
}

/// The editor's hint names the field's own keys through the editor's stack (MD-A, C6): `Enter
/// save · Esc cancel` under the compiled keys, the rebound chords once `[field]` moves them.
#[tokio::test]
async fn the_editor_hint_names_the_field_keys_in_force() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    let hint = bench.key_hint(&section);
    assert!(
        hint.contains("Tab/Shift+Tab field \u{b7} Enter save \u{b7} Esc cancel"),
        "{hint}"
    );

    let bench = bench.with_keys(rebound(FIELD_REBOUND));
    let hint = bench.key_hint(&section);
    assert!(hint.contains("Ctrl+t save \u{b7} Ctrl+o cancel"), "{hint}");
    assert!(
        !hint.contains("Enter") && !hint.contains("Esc"),
        "no literal key is left: {hint}"
    );
}

/// The typed confirmation's hint is the field's keys too (C6, through `views::CAPTURE`).
#[tokio::test]
async fn the_typed_confirmation_names_the_field_keys_in_force() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "d");
    let _ = bench.drained();
    bench.reply(
        &mut section,
        &StoreReply::DeleteReach(Some(Box::new(DeleteReach::default()))),
    );
    bench.key(&mut section, "y");
    let hint = bench.key_hint(&section);
    assert!(hint.contains("Enter confirm \u{b7} Esc stop"), "{hint}");

    let bench = bench.with_keys(rebound(FIELD_REBOUND));
    let hint = bench.key_hint(&section);
    assert!(hint.contains("Ctrl+t confirm \u{b7} Ctrl+o stop"), "{hint}");
    assert!(!hint.contains("Enter"), "no literal key is left: {hint}");
}

/// A compare-and-set miss under an open editor names the key that retries as the editor's stack
/// binds it (MD-A, D-5): `Enter` under the compiled keys, the rebound chord otherwise.
#[tokio::test]
async fn a_stale_reply_names_the_retry_key_in_force() {
    let bench = SectionBench::new().await.with_keys(rebound(FIELD_REBOUND));
    let mut section = homed();
    let opened = demo_tree(&demo(), ids::WORKSPACE_GRAPHICS).await;
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(opened.clone()))),
    );
    let _ = bench.drained();
    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    bench.reply(&mut section, &StoreReply::HierarchyStale(Box::new(opened)));

    let flagged = error_text(&bench, &section, 100);
    assert_eq!(
        flagged,
        [
            "changed elsewhere since you opened it \u{2014} reloaded; Ctrl+t retries against the \
             current row"
        ],
        "{flagged:?}"
    );
}
