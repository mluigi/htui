//! The `rebound_keys` topic of `skills`.

use super::*;

// --- MOD-67 M4: the Library and the attachments pane on their key stacks ----------------------

/// The Skills view over `store` with `keys` (a key file's text) instead of the defaults.
async fn open_with_keys(store: MemStore, keys: &str) -> Harness {
    let keys = htui::keys::load_str(keys).expect("the key file loads");
    let mut harness = Harness::over(store).with_keys(keys);
    register_all(harness.app());
    harness.settle().await;
    harness.key("3");
    harness.settle().await;
    harness
}

/// MOD-67 M4 D6 (PA-3), D11: a rebound `form.save` saves the Library editor, the rename form and
/// the attachments form, each with one write, and their hints name it.
#[tokio::test]
async fn a_rebound_save_saves_the_library_editor_rename_and_attach_form() {
    let store = MemStore::demo();
    let mut harness = open_with_keys(store.clone(), "[form]\nsave = \"f2\"\n").await;
    select(&mut harness, "tests");

    harness.key("e");
    type_text(&mut harness, "Always name the case. ");
    let frame = harness.render();
    assert!(hint(&frame).contains("F2 save"), "{frame}");
    harness.key("f2");
    assert_eq!(harness.queued(), 1, "one SaveSkillVersion");
    harness.settle().await;
    assert_eq!(versions(&store, "tests").await.len(), 2, "v2 was saved");

    harness.key("i");
    let frame = harness.render();
    assert!(hint(&frame).contains("F2 save"), "{frame}");
    type_text(&mut harness, "-x");
    harness.key("f2");
    assert_eq!(harness.queued(), 1, "one EditSkill");
    harness.settle().await;
    let names: Vec<String> = store
        .skills()
        .await
        .expect("the library read")
        .into_iter()
        .map(|skill| skill.name)
        .collect();
    assert_eq!(names, ["rust-style", "tests-x"]);

    harness.key("a");
    harness.key("enter");
    let frame = harness.render();
    assert!(frame.contains("attach tests-x \u{b7} global"), "{frame}");
    assert!(hint(&frame).contains("F2 save"), "{frame}");
    harness.key("f2");
    assert_eq!(harness.queued(), 1, "one SetSkillBinding");
    harness.settle().await;
    let frame = harness.render();
    assert!(notice(&frame).contains("attached to global"), "{frame}");
}

/// MOD-67 M4 D11: a rebound `skills.ask_agent` opens the agent help from the Library editor;
/// `ctrl-g` no longer does, and the hint names the new key.
#[tokio::test]
async fn a_rebound_ask_agent_opens_help_from_the_library_editor() {
    let mut harness = open_with_keys(MemStore::demo(), "[skills]\nask_agent = \"f3\"\n").await;
    select(&mut harness, "rust-style");
    harness.key("e");
    let frame = harness.render();
    assert!(hint(&frame).contains("F3 ask agent"), "{frame}");
    harness.key("ctrl-g");
    assert_eq!(harness.queued(), 0, "`ctrl-g` asks for no agents");
    assert!(!harness.render().contains(" ask an agent "), "no help");
    harness.key("f3");
    assert_eq!(harness.queued(), 1, "the help asks for the agents");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains(" ask an agent "),
        "the help is open: {frame}"
    );
}

/// MOD-67 M4 PA-2: the Library editor hands `Tab` to the shell, and its status line says so.
#[tokio::test]
async fn the_library_editor_status_line_keeps_tab() {
    let mut harness = open().await;
    select(&mut harness, "rust-style");
    harness.key("e");
    // The status line is gone (MOD-115): the keys it was built from still say `Tab` is the shell's.
    let stack = harness.app().active_stack().expect("a converted view");
    let line = harness.app().keys.status_line(stack, |_| true);
    assert!(
        line.starts_with("Ctrl+c quit · Ctrl+PgDn next tab · Ctrl+PgUp previous tab · F1 help"),
        "{line}"
    );
}

/// MOD-67 M4 (ANA-26 §2.6 defect 3): the detach question answers `confirm.yes` only; `alt-y` is
/// not `y`, so it detaches nothing and the question stays.
#[tokio::test]
async fn alt_y_at_the_detach_question_detaches_nothing() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("j");
    harness.key("j"); // the workspace row sits first (MOD-127 M1 T4)
    harness.key("x");
    harness.key("alt-y");
    assert_eq!(harness.queued(), 0, "no SetSkillBinding");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        notice(&frame).contains("detach `tests` from htui?"),
        "the question stays: {frame}"
    );
    assert!(htui_row(&store, ids::SKILL_TESTS).await.is_some());
    harness.key("y");
    harness.settle().await;
    assert!(
        htui_row(&store, ids::SKILL_TESTS).await.is_none(),
        "`y` detached it"
    );
}

/// MOD-67 M4 (§1 item 5): `F1` opens the `?` box over the attachments form, which names the
/// pane's keys and the modal global ones; `F1` again closes it and the form is still open.
#[tokio::test]
async fn f1_opens_help_over_the_attach_form_and_it_stays() {
    let mut harness = open_platform_over(MemStore::demo()).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("j");
    harness.key("enter");
    harness.key("f1");
    let frame = harness.render();
    assert!(frame.contains("Attachments:"), "{frame}");
    assert!(frame.contains("Global: Ctrl+c quit · F1 help"), "{frame}");
    harness.key("f1");
    let frame = harness.render();
    assert!(!frame.contains("Attachments:"), "the box closed: {frame}");
    assert!(
        frame.contains("effective:"),
        "the form is still open: {frame}"
    );
}

/// MOD-67 M4: `Down` and `Up` are `form.next_field`/`prev_field` through the view defaults, so
/// they move the rename form's and the attachments form's focus.
#[tokio::test]
async fn down_and_up_move_the_rename_and_attach_form_fields() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    select(&mut harness, "tests");
    harness.key("i");
    harness.key("down");
    type_text(&mut harness, "z");
    harness.key("enter");
    harness.settle().await;
    let row = skill_row(&store, "tests").await.expect("the row");
    assert!(row.description.ends_with('z'), "{:?}", row.description);

    harness.key("a");
    harness.key("j");
    harness.key("enter");
    harness.key("down");
    type_text(&mut harness, "z");
    let frame = harness.render();
    assert!(frame.contains("z"), "the pin took the key: {frame}");
    assert!(
        line_with(&frame, "pin").contains("z"),
        "`down` focused the pin: {frame}"
    );
    harness.key("backspace");
    harness.key("up");
    harness.key("space");
    let frame = harness.render();
    assert!(
        frame.contains("activation  \u{2039} by glob"),
        "`up` went back to the activation: {frame}"
    );
}

/// MOD-67 M4 (ANA-26 §2.6 defect 1): a browse key is a chord, modifiers included, so `ctrl-e`,
/// `ctrl-a` and `ctrl-n` hand nothing to `$EDITOR`, open no pane and no prompt; in the pane,
/// `ctrl-x` asks nothing.
#[tokio::test]
async fn ctrl_chords_open_nothing_in_library_browse_or_the_pane() {
    let mut harness = open_platform_over(MemStore::demo()).await;
    select(&mut harness, "tests");
    let browse = hint(&harness.render());
    for chord in ["ctrl-e", "ctrl-a", "ctrl-n"] {
        harness.key(chord);
        assert!(
            harness.app().take_external_edit().is_none(),
            "`{chord}` asked for no editor"
        );
        let frame = harness.render();
        assert_eq!(hint(&frame), browse, "`{chord}` opened nothing: {frame}");
        assert!(!frame.contains(" attachments \u{b7} "), "{frame}");
    }
    assert_eq!(harness.queued(), 0, "nothing sent");

    harness.key("a");
    harness.key("j");
    harness.key("ctrl-x");
    let frame = harness.render();
    assert!(frame.contains(" attachments \u{b7} "), "{frame}");
    assert!(!notice(&frame).contains("detach"), "no question: {frame}");
    harness.key("y");
    harness.settle().await;
    assert!(
        !notice(&harness.render()).contains("detached"),
        "`y` after `ctrl-x` answers nothing"
    );
}

/// MOD-67 M4 D11, the lane's rebinding test: `[skills.library] import = "M"` opens the import form
/// on `M`, `I` opens nothing, and the browse hint names the new key.
#[tokio::test]
async fn a_rebound_library_import_opens_the_form_and_i_is_inert() {
    let mut harness = open_with_keys(MemStore::demo(), "[skills.library]\nimport = \"M\"\n").await;
    let frame = harness.render();
    assert!(hint(&frame).contains("M import"), "{frame}");
    assert!(!hint(&frame).contains("I import"), "{frame}");
    harness.key("I");
    let frame = harness.render();
    assert!(!frame.contains(" import skills "), "`I` is inert: {frame}");
    harness.key("M");
    let frame = harness.render();
    assert!(
        frame.contains(" import skills "),
        "`M` opens the form: {frame}"
    );
}

/// MOD-67 M6 D4: a rebound save key is the one the Library's notices name, after an `$EDITOR`
/// return and after a stale save alike.
#[tokio::test]
async fn a_rebound_save_key_is_named_by_the_skills_notices() {
    let store = MemStore::demo();
    let mut harness = open_with_keys(store.clone(), "[form]\nsave = \"f2\"\n").await;
    select(&mut harness, "rust-style");
    harness.key("E");
    let Some((tab, _)) = harness.app().take_external_edit() else {
        panic!("`E` asked for the editor");
    };
    harness.app().finish_external_edit(
        tab,
        ExternalEditOutcome::Edited("Prefer `expect`.\n".to_owned()),
    );
    let frame = harness.render();
    assert!(
        notice(&frame).contains("edited in $EDITOR \u{2014} F2 saves"),
        "{frame}"
    );

    let elsewhere = store
        .add_skill_version(
            ids::SKILL_RUST_STYLE,
            2,
            NewSkillVersion {
                body: "Saved elsewhere.".to_owned(),
                source: serde_json::json!({}),
                created_by: ids::USER,
            },
        )
        .await
        .expect("the direct write");
    assert!(matches!(elsewhere, CasOutcome::Applied(ref row) if row.version == 3));
    harness.key("f2");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        notice(&frame).contains("your draft is kept and F2 saves it as v4"),
        "{frame}"
    );
}

/// MOD-67 M6 D4: a rebound edit key is the one a refused name sends the user to.
#[tokio::test]
async fn a_rebound_reload_and_edit_key_are_named() {
    let mut harness = open_with_keys(
        MemStore::demo(),
        "[skills.library]\nreload = \"f5\"\nedit = \"o\"\n",
    )
    .await;
    harness.key("n");
    type_text(&mut harness, "tests");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("`tests` exists \u{2014} select it and press o"),
        "{frame}"
    );
}

/// MOD-115 M2 §7, §8 (T7): `Tab` focuses the pane, where `k` leaves the library's cursor where
/// it is; a view switch is a place in the history, and Back returns to the library and the skill
/// it was on.
#[tokio::test]
async fn the_pane_takes_motion_and_back_returns_to_the_skill_left() {
    let mut harness = open().await;
    select(&mut harness, "tests");
    harness.key("tab");
    harness.key("k");
    harness.key("g");
    harness.settle().await;
    let frame = harness.render();
    assert!(titled(&frame, "tests v"), "the cursor stayed:\n{frame}");

    harness.key("tab");
    harness.key("l");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        !titled(&frame, "tests v"),
        "on the Templates view:\n{frame}"
    );
    // RV3 (review M1): back on the library, its cursor moves off `tests`, so the Back that
    // returns there has to put the row back, not only the view.
    harness.key("h");
    harness.key("k");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        !titled(&frame, "tests v"),
        "the cursor left `tests`:\n{frame}"
    );
    harness.key("backspace");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        !titled(&frame, "tests v"),
        "back on the Templates view:\n{frame}"
    );
    harness.key("backspace");
    harness.settle().await;
    let frame = harness.render();
    assert!(titled(&frame, "tests v"), "back on `tests`:\n{frame}");
}

/// MOD-115 M2 §7 (T7 repair): the name prompt takes every key, so with the list zoomed `n`
/// draws it, and what is typed, over the zoomed list.
#[tokio::test]
async fn the_name_prompt_opened_with_the_list_zoomed_is_on_screen() {
    let mut harness = open().await;
    harness.key("z");
    harness.settle().await;
    harness.render();
    harness.key("n");
    type_text(&mut harness, "qwe");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        titled(&frame, "new skill ") && line_has(&frame, &["name", "qwe"]),
        "the prompt is drawn:\n{frame}"
    );
}

/// MOD-115 M2 §8, RV3 (review M2): the history names the skill left, not its row. A skill
/// created between leaving and Back sorts before `tests` and moves its row down one; Back still
/// lands on `tests`, not on the skill that took its row.
#[tokio::test]
async fn back_lands_on_the_skill_left_after_a_create_moved_its_row() {
    let mut harness = open().await;
    select(&mut harness, "tests");
    // To the Templates view and back: the library's place is in the history.
    harness.key("l");
    harness.key("h");
    harness.settle().await;
    harness.key("n");
    type_text(&mut harness, "aaa-docs");
    harness.key("enter");
    type_text(&mut harness, "How docs read");
    harness.key("enter");
    type_text(&mut harness, "Write in the active voice.");
    harness.key("ctrl-s");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        titled(&frame, "aaa-docs v1 (head v1)"),
        "the new skill, first in the library, is under the cursor:\n{frame}"
    );
    harness.key("backspace");
    harness.settle().await;
    harness.render();
    harness.key("backspace");
    harness.settle().await;
    let frame = harness.render();
    assert!(titled(&frame, "tests v"), "back on `tests`:\n{frame}");
}

// ---- MOD-115 M4 L-skills: the view on the kit --------------------------------------------------

/// MOD-81, MOD-115 M4 E5: the Library at 80 columns: the list with the view chips on its top
/// border and its own keys on its bottom one, the body beside it with its title and estimate.
#[tokio::test]
async fn the_library_at_80_columns() {
    let mut harness = Harness::over(MemStore::demo()).size(80, 24);
    register_all(harness.app());
    harness.settle().await;
    harness.key("3");
    harness.settle().await;
    select(&mut harness, "rust-style");
    let frame = harness.render();
    assert!(
        frame.contains(" Skills  Templates "),
        "the view chips: {frame}"
    );
    assert!(
        !frame.contains("Skills \u{2502} Templates"),
        "no switch line: {frame}"
    );
    assert!(
        frame.contains("rust-style v2 (head v2) \u{b7} ~42 tokens"),
        "{frame}"
    );
    assert!(
        hint(&frame).contains("I import"),
        "the list's keys: {frame}"
    );
    insta::assert_snapshot!("library_80", frame);
}
