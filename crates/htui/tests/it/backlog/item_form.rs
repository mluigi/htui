//! The `item_form` topic of `backlog`.

use super::*;

// ---------------------------------------------------------------------------------------------
// New and edit (MOD-13 milestone 2, plan D1-D11, blueprint §5).
// ---------------------------------------------------------------------------------------------

/// From the item form's Title, `Tab` four times to Paths: Priority, Tags, Graph, Paths.
const TITLE_TO_PATHS: [&str; 4] = ["tab", "tab", "tab", "tab"];

/// The arrival row's title, the one `e` opens on.
const ANA_1_TITLE: &str = "Data model, box registry and sync topology";

/// A title-only patch, as another process would write it.
fn retitled(title: &str) -> ItemPatch {
    ItemPatch {
        title: Some(title.to_owned()),
        author_id: ids::USER,
        box_id: Some(ids::BOX),
        reason: "edited".to_owned(),
        ..ItemPatch::default()
    }
}

/// D1, A5: `N`, a title and `Ctrl+S` mint the item; the list re-reads, selects it and the Body
/// shows it. List selection is style-only, so the detail pane is what proves the selection.
#[tokio::test]
async fn n_mints_an_item_and_reveals_it() {
    let mut harness = backlog().await;
    keys(&mut harness, &["N"]).await;
    type_text(&mut harness, "Fresh item");
    keys(&mut harness, &["ctrl-s"]).await;
    let detail = detail_pane(&harness.render());
    assert!(detail.contains("ANA-3"), "the minted key:\n{detail}");
    assert!(detail.contains("Fresh item"), "its title:\n{detail}");
    assert!(
        !detail.contains("New item"),
        "the form closed on the write:\n{detail}"
    );
    assert_eq!(harness.app().status, None, "a mint raises nothing");
}

/// D5, D9 (blueprint E3): `e`, a changed title and `Ctrl+S` land version 2, and the Body shows the
/// re-read head. The new title is 45 characters, so the Body wraps it inside the 43-column pane.
#[tokio::test]
async fn e_edits_the_title_and_the_body_shows_version_2() {
    let store = MemStore::demo();
    let mut harness = backlog_over(store.clone()).await;
    keys(&mut harness, &["e"]).await;
    type_text(&mut harness, " v2");
    keys(&mut harness, &["ctrl-s"]).await;
    let head = store
        .item(ids::HTUI_ANA_1)
        .await
        .expect("the memory store never fails")
        .expect("the demo item exists");
    assert_eq!(head.title, format!("{ANA_1_TITLE} v2"));
    assert_eq!(head.version, 2);
    let detail = detail_pane(&harness.render());
    // The pane's rows, border and padding dropped, joined: the wrapped title reads whole again.
    let text = detail
        .lines()
        .map(|line| line.trim_end_matches('\u{2502}').trim())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        text.contains(&format!("{ANA_1_TITLE} v2")),
        "the new title:\n{detail}"
    );
    assert!(detail.contains("version 2"), "the new version:\n{detail}");
    assert!(
        !detail.contains(" Edit "),
        "the form closed on the write:\n{detail}"
    );
    assert_eq!(harness.app().status, None, "an edit raises nothing");
}

/// D4: a touched path naming no repo of the project is refused by the form, by name, before
/// anything is sent; nothing is written and the status line stays clean. The demo has no repos
/// and `MOD-145 P19` refuses a repo-less project first, so the test seeds a primary repo `htui`.
#[tokio::test]
async fn an_unknown_repo_in_touched_paths_is_refused_by_name() {
    let store = MemStore::demo();
    store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "htui".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("create a repo");
    let before = store.item_count();
    let mut harness = backlog_over(store.clone()).await;
    keys(&mut harness, &["N"]).await;
    type_text(&mut harness, "Fresh item");
    keys(&mut harness, &TITLE_TO_PATHS).await;
    type_text(&mut harness, "nope:src");
    keys(&mut harness, &["ctrl-s"]).await;
    let frame = harness.render();
    // The pane wraps the sentence after `names `nope`,`, so each half is matched on its own line.
    assert!(
        frame.contains("names `nope`,") && frame.contains("which is not a repo of this project"),
        "the refusal names it:\n{frame}"
    );
    assert!(frame.contains("New item"), "the form stays open:\n{frame}");
    assert_eq!(store.item_count(), before, "nothing was written");
    assert_eq!(harness.app().status, None, "a form-side refusal");
}

/// D2, A11 (blueprint E11): offline, `N` and `e` are refused by the worker before anything is
/// read. The status line carries the read-only sentence under `item_form`, no form opens, and
/// the mirror is untouched.
///
/// With item rows in the mirror the first `Items` reply selects `ANA-1` and sends its detail
/// reads, so the status line is not clean on arrival; it is cleared before each key instead.
#[tokio::test]
async fn offline_n_and_e_are_refused_with_the_read_only_notice() {
    let _keyring = htui_store::testkit::mock_keyring().await;
    let root = tempfile::tempdir().expect("a throwaway config root");
    let (mut harness, cache) = offline_backlog(root.path()).await;
    assert!(
        on_item(&harness.render(), "ANA-1"),
        "the mirror's items are listed and the first is selected"
    );
    let refused = format!("item_form: store unreachable: {DATABASE_UNREACHABLE}");

    harness.app().status = None;
    keys(&mut harness, &["N"]).await;
    assert_eq!(harness.app().status, Some(refused.clone()), "`N` offline");
    let frame = harness.render();
    assert!(!frame.contains("New item"), "no form opened:\n{frame}");

    harness.app().status = None;
    keys(&mut harness, &["e"]).await;
    assert_eq!(harness.app().status, Some(refused), "`e` offline");
    let frame = harness.render();
    assert!(!frame.contains(" Edit "), "no form opened:\n{frame}");

    let ana_1 = cache
        .item(ids::HTUI_ANA_1)
        .await
        .expect("the mirror answers")
        .expect("the seeded item");
    assert_eq!(ana_1.version, 1, "nothing was written");
    let platform = Scope::from_workspace(&workspace("platform").await);
    let items = cache
        .items(&platform, &ItemFilter::default())
        .await
        .expect("the mirror answers");
    assert_eq!(items.len(), 11, "nothing was minted");
}

/// D8: `N` and `e` are on the Backlog's help line (MOD-67 M5 PA-3: the `?` box, `e` under
/// `Common` as `common.edit`).
#[tokio::test]
async fn n_and_e_are_on_the_backlog_help_line() {
    let mut harness = Harness::demo();
    htui::app::register_all(harness.app());
    harness.key("?");
    let help = harness.render();
    assert!(help.contains("N new item"), "{help}");
    assert!(help.contains("Common: e edit"), "{help}");
}

/// D8: the new form in the detail pane, a title typed: the project picker, the hinted kind, the
/// kind-default graph.
#[tokio::test]
async fn the_new_item_form_renders_in_the_detail_pane() {
    let mut harness = backlog().await;
    keys(&mut harness, &["N"]).await;
    type_text(&mut harness, "Fresh item");
    let frame = harness.render();
    assert!(frame.contains(" New item \u{b7} htui "), "{frame}");
    // MOD-115 M4 L-forms: the focused row carries the kit gutter (and band).
    assert!(
        frame.contains("\u{258c}title "),
        "the focus is on Title:\n{frame}"
    );
    assert!(frame.contains("\u{2039} ANA "), "the hinted kind:\n{frame}");
    assert!(frame.contains("kind default"), "{frame}");
    insta::assert_snapshot!("item_form_new", frame);
}

/// D8: the edit form opens on the item at its version, with no project picker.
#[tokio::test]
async fn the_edit_item_form_renders_in_the_detail_pane() {
    let mut harness = backlog().await;
    keys(&mut harness, &["e"]).await;
    let frame = harness.render();
    assert!(frame.contains(" Edit ANA-1 (v1) "), "{frame}");
    assert!(
        !frame.contains(" project    \u{2039}"),
        "an edit has no project row:\n{frame}"
    );
    insta::assert_snapshot!("item_form_edit", frame);
}

// ---------------------------------------------------------------------------------------------
// Divergence (MOD-13 milestone 3, plan D1-D9).
// ---------------------------------------------------------------------------------------------

/// From the item form's Title, `Tab` five times to Body: Priority, Tags, Graph, Paths, Body.
const TITLE_TO_BODY: [&str; 5] = ["tab"; 5];

/// `ANA-1`'s head as `(title, version)`.
async fn ana_1_head(store: &MemStore) -> (String, i32) {
    let head = store
        .item(ids::HTUI_ANA_1)
        .await
        .expect("the memory store never fails")
        .expect("the demo item exists");
    (head.title, head.version)
}

/// `patch` written at version 1 through a held clone, as another process would: the head moves
/// to version 2 under the open form.
async fn their_write(store: &MemStore, patch: ItemPatch) {
    let outcome = store
        .update_item(ids::HTUI_ANA_1, 1, patch)
        .await
        .expect("the memory store never fails");
    assert!(
        matches!(outcome, UpdateOutcome::Updated(_)),
        "the other write is at the head: {outcome:?}"
    );
}

/// The state the divergence view gives `field`, read off that field's own row: the block title,
/// the column headers and the hint line name `theirs` and `mine` whatever the rows say.
fn divergence_state<'a>(frame: &'a str, field: &str) -> &'a str {
    frame
        .lines()
        .find_map(|line| {
            let mut words = line.trim_start_matches('\u{2502}').split_whitespace();
            if words.next() == Some(field) {
                words.next()
            } else {
                None
            }
        })
        .unwrap_or_else(|| panic!("a {field:?} row in the view:\n{frame}"))
}

/// `e`, their write, ` mine` typed after the title and `Ctrl+S`: the stale save opens the view.
async fn diverged_on(store: &MemStore, theirs: ItemPatch) -> Harness {
    let mut harness = backlog_over(store.clone()).await;
    keys(&mut harness, &["e"]).await;
    their_write(store, theirs).await;
    type_text(&mut harness, " mine");
    keys(&mut harness, &["ctrl-s"]).await;
    harness
}

/// D1, D3-D5, D9 (rewrites milestone 2's stale-edit case): a stale `Ctrl+S` opens the three-way
/// view and writes nothing; `m` rebases the form on the head with my title; `Ctrl+S` then lands
/// it at version 3 and the Body shows the re-read head (E4: `version 3`).
#[tokio::test]
async fn a_stale_edit_opens_the_view_and_m_lands_mine_at_version_3() {
    let store = MemStore::demo();
    let mut harness = diverged_on(&store, retitled("Theirs")).await;
    let frame = harness.render();
    for wanted in [
        "ANA-1  v1 \u{2192} theirs v2",
        "Theirs",
        "sync topology mine",
    ] {
        assert!(frame.contains(wanted), "{wanted:?} in the view:\n{frame}");
    }
    assert_eq!(
        divergence_state(&frame, "title"),
        "conflict",
        "both sides retitled:\n{frame}"
    );
    assert_eq!(
        ana_1_head(&store).await,
        ("Theirs".to_owned(), 2),
        "the stale save wrote nothing"
    );

    keys(&mut harness, &["m"]).await;
    let frame = harness.render();
    assert!(
        frame.contains(" Edit ANA-1 (v2) "),
        "the form is rebased on the head:\n{frame}"
    );
    assert!(frame.contains("rebased on v2"), "and says so:\n{frame}");

    keys(&mut harness, &["ctrl-s"]).await;
    assert_eq!(
        ana_1_head(&store).await,
        (format!("{ANA_1_TITLE} mine"), 3),
        "mine lands on top of theirs"
    );
    let detail = detail_pane(&harness.render());
    assert!(detail.contains("version 3"), "the new version:\n{detail}");
    assert!(
        !detail.contains(" Edit "),
        "the form closed on the write:\n{detail}"
    );
    assert_eq!(harness.app().status, None, "a resolution raises nothing");
}

/// D2 end to end: their priority and my title do not conflict, so `m` keeps both.
#[tokio::test]
async fn a_resolution_keeps_their_priority_and_my_title() {
    let store = MemStore::demo();
    let theirs = ItemPatch {
        priority: Some(9),
        author_id: ids::USER,
        box_id: Some(ids::BOX),
        reason: "edited".to_owned(),
        ..ItemPatch::default()
    };
    let mut harness = diverged_on(&store, theirs).await;
    let frame = harness.render();
    assert_eq!(
        divergence_state(&frame, "priority"),
        "theirs",
        "only they moved the priority:\n{frame}"
    );
    assert_eq!(
        divergence_state(&frame, "title"),
        "mine",
        "only I moved the title:\n{frame}"
    );

    keys(&mut harness, &["m", "ctrl-s"]).await;
    let head = store
        .item(ids::HTUI_ANA_1)
        .await
        .expect("the memory store never fails")
        .expect("the demo item exists");
    assert_eq!(head.priority, 9, "their priority");
    assert_eq!(head.title, format!("{ANA_1_TITLE} mine"), "my title");
    assert_eq!(head.version, 3);
    assert_eq!(harness.app().status, None, "a resolution raises nothing");
}

/// D5: `Esc` in the view returns to the form with its token and its text; a second `Ctrl+S`
/// compares again and still writes nothing, and the form then closes as ever.
#[tokio::test]
async fn esc_from_the_view_keeps_the_text_and_the_head() {
    let store = MemStore::demo();
    let mut harness = diverged_on(&store, retitled("Theirs")).await;

    keys(&mut harness, &["esc"]).await;
    let frame = harness.render();
    assert!(
        frame.contains(" Edit ANA-1 (v1) "),
        "the form keeps its token:\n{frame}"
    );
    assert!(frame.contains("still behind v2"), "and says so:\n{frame}");
    // The title row scrolls inside its `TextField`, so only the typed tail is sure to show.
    assert!(frame.contains("mine"), "the typed text is kept:\n{frame}");
    assert_eq!(ana_1_head(&store).await, ("Theirs".to_owned(), 2));

    keys(&mut harness, &["ctrl-s"]).await;
    let frame = harness.render();
    assert!(frame.contains("theirs v2"), "the view is back:\n{frame}");
    assert_eq!(
        ana_1_head(&store).await,
        ("Theirs".to_owned(), 2),
        "the second save wrote nothing either"
    );

    keys(&mut harness, &["esc", "esc"]).await;
    let frame = harness.render();
    assert!(!frame.contains(" Edit "), "the form is closed:\n{frame}");
    assert_eq!(ana_1_head(&store).await, ("Theirs".to_owned(), 2));
}

/// D4: the view over the whole tab, list pane included: the header, the field rows with their
/// states, the body's two diffs side by side and the hint. Paths are the same on all three
/// sides, so there is no `Tab body/paths`.
#[tokio::test]
async fn the_divergence_view_renders_over_the_whole_tab() {
    let store = MemStore::demo();
    let mut harness = backlog_over(store.clone()).await;
    keys(&mut harness, &["e"]).await;
    their_write(
        &store,
        ItemPatch {
            body: Some("Their body.".to_owned()),
            ..retitled("Theirs")
        },
    )
    .await;
    type_text(&mut harness, " mine");
    keys(&mut harness, &TITLE_TO_BODY).await;
    // The body's cursor starts at byte 0, so this prepends.
    type_text(&mut harness, "Mine first. ");
    keys(&mut harness, &["ctrl-s"]).await;
    let frame = harness.render();
    for wanted in [
        "ANA-1  v1 \u{2192} theirs v2",
        "--- ancestor v1",
        "+++ theirs v2",
        "+++ mine",
        // MOD-67 M5 PA-3, D9: the hint's parts join with ` · `.
        "t theirs wins · m mine wins · Esc back",
    ] {
        assert!(frame.contains(wanted), "{wanted:?} in the view:\n{frame}");
    }
    let conflicts = frame
        .lines()
        .filter(|line| line.contains("conflict"))
        .collect::<Vec<_>>();
    assert!(
        conflicts.iter().any(|line| line.contains("title"))
            && conflicts.iter().any(|line| line.contains("body")),
        "title and body conflict:\n{frame}"
    );
    assert!(
        !frame.contains("Tab body/paths"),
        "paths are the same:\n{frame}"
    );
    insta::assert_snapshot!("item_divergence", frame);
}

// ---------------------------------------------------------------------------------------------
// $EDITOR round-trip (MOD-13 milestone 4, plan D1-D8).
// ---------------------------------------------------------------------------------------------

/// `ANA-1`'s head row.
async fn ana_1(store: &MemStore) -> Item {
    store
        .item(ids::HTUI_ANA_1)
        .await
        .expect("the memory store never fails")
        .expect("the demo item exists")
}

/// D3, D4: `e`, Body, `Ctrl+E` asks the loop for the editor with ANA-1's body; the text that
/// comes back lands in the form (minus the editor's final newline, D5) and `Ctrl+S` saves it as
/// version 2.
#[tokio::test]
async fn ctrl_e_hands_the_body_out_and_ctrl_s_saves_what_came_back() {
    let store = MemStore::demo();
    let mut harness = backlog_over(store.clone()).await;
    keys(&mut harness, &["e"]).await;
    keys(&mut harness, &TITLE_TO_BODY).await;
    keys(&mut harness, &["ctrl-e"]).await;
    assert_eq!(
        harness.app().take_external_edit(),
        Some((
            BacklogTab::ID,
            ExternalEdit {
                text: ana_1(&store).await.body,
                stem: "ANA-1-body".to_owned(),
            }
        ))
    );
    assert!(harness.app().take_external_edit().is_none(), "asked once");

    harness.app().finish_external_edit(
        BacklogTab::ID,
        ExternalEditOutcome::Edited("New body.\n".to_owned()),
    );
    let frame = harness.render();
    assert!(frame.contains("edited in $EDITOR"), "the notice:\n{frame}");
    assert!(
        frame.contains(" Edit ANA-1 (v1) "),
        "the form, unsaved:\n{frame}"
    );

    keys(&mut harness, &["ctrl-s"]).await;
    let head = ana_1(&store).await;
    assert_eq!(head.body, "New body.", "D5 dropped the editor's newline");
    assert_eq!(head.version, 2);
    let detail = detail_pane(&harness.render());
    assert!(detail.contains("version 2"), "the new version:\n{detail}");
    assert!(
        !detail.contains(" Edit "),
        "the form closed on the write:\n{detail}"
    );
    assert_eq!(
        harness.app().status,
        None,
        "an external edit raises nothing"
    );
}

/// The PRD risk (blueprint E2). Two batches of app-origin polls (`StoreState`, `Waiting`) are
/// served, one on each side of the editor's outcome: they are addressed to the shell, not the
/// tab, so this pins only that they cannot reach or disturb the open form (nothing Backlog-bound
/// can be in flight while an idle form is open). The real asserts are the rest: another writer
/// moves the head while the editor is open, the editor's text and the form's token survive, and
/// `Ctrl+S` is stale and opens the three-way view with the editor's body as mine.
#[tokio::test]
async fn a_reply_and_a_concurrent_write_around_the_editor_end_in_the_divergence_view() {
    let store = MemStore::demo();
    let mut harness = backlog_over(store.clone()).await;
    keys(&mut harness, &["e"]).await;
    keys(&mut harness, &TITLE_TO_BODY).await;
    // One shell refresh (`update.rs`'s private `TICKS_PER_REFRESH` is 4): `StoreState` and
    // `Waiting` are queued, not served.
    for _ in 0..4 {
        harness.app().update(Action::Tick);
    }
    // `key`, not `keys`: nothing is served yet.
    harness.key("ctrl-e");
    let (tab, edit) = harness
        .app()
        .take_external_edit()
        .expect("`Ctrl+E` asked for the editor");
    their_write(&store, retitled("Theirs")).await;
    // The queued replies land before the outcome (the plan's order)...
    assert!(harness.queued() > 0, "the refresh's polls are in flight");
    harness.settle().await;
    assert_eq!(harness.queued(), 0, "and served before the outcome");
    for _ in 0..4 {
        harness.app().update(Action::Tick);
    }
    harness.app().finish_external_edit(
        tab,
        ExternalEditOutcome::Edited(format!("{}\nWritten in the editor.\n", edit.text)),
    );
    // ...and these after it (the loop's: `finish_external_edit`, then the next `select!`).
    assert!(
        harness.queued() > 0,
        "the second refresh's polls are in flight"
    );
    harness.settle().await;
    assert_eq!(harness.queued(), 0, "and served after the outcome");
    let frame = harness.render();
    assert!(frame.contains("edited in $EDITOR"), "the notice:\n{frame}");
    assert!(
        frame.contains(" Edit ANA-1 (v1) "),
        "the token did not move:\n{frame}"
    );

    keys(&mut harness, &["ctrl-s"]).await;
    let frame = harness.render();
    for wanted in ["ANA-1  v1 \u{2192} theirs v2", "Written in the editor."] {
        assert!(frame.contains(wanted), "{wanted:?} in the view:\n{frame}");
    }
    assert_eq!(divergence_state(&frame, "title"), "theirs", "{frame}");
    assert_eq!(divergence_state(&frame, "body"), "mine", "{frame}");
    assert_eq!(
        ana_1_head(&store).await,
        ("Theirs".to_owned(), 2),
        "the stale save wrote nothing"
    );

    keys(&mut harness, &["m"]).await;
    keys(&mut harness, &["ctrl-s"]).await;
    let head = ana_1(&store).await;
    assert_eq!(head.title, "Theirs");
    assert_eq!(head.body, format!("{}\nWritten in the editor.", edit.text));
    assert_eq!(head.version, 3);
    assert_eq!(harness.app().status, None, "a resolution raises nothing");
}

/// E3: a real (fake) editor through the public `editor::run`, with the `ExternalEdit` the app
/// asked for. It appends a line and saves with a final newline, as an editor does; D5 drops that
/// newline, so the stored body ends on the appended line. No terminal is driven:
/// `run_suspended`'s leave/enter is pinned by `editor.rs`'s `suspension` tests.
#[cfg(unix)]
#[tokio::test]
async fn a_fake_editor_appends_a_line_and_ctrl_s_saves_it() {
    use htui::editor::EditorCommand;

    let store = MemStore::demo();
    let mut harness = backlog_over(store.clone()).await;
    keys(&mut harness, &["e"]).await;
    keys(&mut harness, &TITLE_TO_BODY).await;
    keys(&mut harness, &["ctrl-e"]).await;
    let (tab, edit) = harness
        .app()
        .take_external_edit()
        .expect("`Ctrl+E` asked for the editor");

    let dir = tempfile::TempDir::new().expect("a temp dir");
    let path = dir.path().join("append");
    // R-13, TOOL-16: written by a `sh` child, so no fork in this process can hold it open.
    crate::write_executable::write_executable(
        &path,
        "#!/bin/sh\nprintf '\\nAppended by the editor.\\n' >> \"$1\"\n",
    );
    let cmd = EditorCommand::resolve(move |key: &str| {
        (key == "VISUAL").then(|| format!("'{}'", path.display()))
    });
    let outcome = htui::editor::run(&cmd, &edit.text, &edit.stem).await;
    assert_eq!(
        outcome,
        ExternalEditOutcome::Edited(format!("{}\nAppended by the editor.\n", edit.text))
    );

    harness.app().finish_external_edit(tab, outcome);
    keys(&mut harness, &["ctrl-s"]).await;
    let head = ana_1(&store).await;
    assert_eq!(
        head.body,
        format!("{}\nAppended by the editor.", edit.text),
        "D5 dropped the editor's final newline"
    );
    assert_eq!(head.version, 2);
    assert_eq!(
        harness.app().status,
        None,
        "an external edit raises nothing"
    );
}

/// D6: offline no form opens, so `Ctrl+E` asks for no editor; with no form the chord reaches the
/// detail pane, and nothing there or globally claims it.
#[tokio::test]
async fn offline_ctrl_e_asks_for_no_editor() {
    let _keyring = htui_store::testkit::mock_keyring().await;
    let root = tempfile::tempdir().expect("a throwaway config root");
    let (mut harness, _cache) = offline_backlog(root.path()).await;
    let refused = format!("item_form: store unreachable: {DATABASE_UNREACHABLE}");

    harness.app().status = None;
    keys(&mut harness, &["e"]).await;
    assert_eq!(harness.app().status, Some(refused), "`e` offline");
    let frame = harness.render();
    assert!(!frame.contains(" Edit "), "no form opened:\n{frame}");

    keys(&mut harness, &["ctrl-e"]).await;
    assert!(harness.app().take_external_edit().is_none());
}

/// MOD-67 M6 D4: a rebound save key is the one the item form's notices name: the `$EDITOR`
/// return's, and the one `Esc` from the divergence view leaves.
#[tokio::test]
async fn a_rebound_save_key_is_named_by_the_item_form() {
    let store = MemStore::demo();
    let file =
        htui::keys::load_str("version = 1\n[form]\nsave = \"f2\"\n").expect("the key file loads");
    let mut harness = Harness::over(store.clone())
        .with_keys(file)
        .with_tab(Box::new(BacklogTab::new()))
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()));
    harness.drive_to_end().await;
    harness.app().update(Action::SetScope {
        workspace: workspace("platform").await,
    });
    harness.drive_to_end().await;

    keys(&mut harness, &["e"]).await;
    keys(&mut harness, &TITLE_TO_BODY).await;
    keys(&mut harness, &["ctrl-e"]).await;
    assert!(harness.app().take_external_edit().is_some(), "asked");
    harness.app().finish_external_edit(
        BacklogTab::ID,
        ExternalEditOutcome::Edited("New body.\n".to_owned()),
    );
    let frame = harness.render();
    assert!(
        frame.contains("edited in $EDITOR \u{2014} F2 saves"),
        "the notice:\n{frame}"
    );

    their_write(&store, retitled("Theirs")).await;
    keys(&mut harness, &["f2"]).await;
    assert!(harness.render().contains("theirs v2"), "the view opened");
    keys(&mut harness, &["esc"]).await;
    let frame = harness.render();
    assert!(
        frame.contains("still behind v2; F2 compares again"),
        "the notice:\n{frame}"
    );
}

/// Review M3: `e` asks for the item form's data, and `tab`, `tab`, `z` zoom the activity pane
/// before it returns; the reply then opens the form, whose modal stack holds the keys, over the
/// zoomed pane, and the panel is not drawn over it (`App::paint_panes`).
#[tokio::test]
async fn an_item_form_whose_data_returns_after_the_activity_zoom_is_drawn_over_it() {
    let mut harness = backlog().await;
    down(&mut harness, TO_FEAT_1).await;
    harness.render();
    for key in ["e", "tab", "tab", "z"] {
        harness.key(key);
        harness.render();
    }
    let zoomed = harness.render();
    assert!(
        zoomed.contains("\u{2500} Activity \u{b7}") && !zoomed.contains("Edit FEAT-1"),
        "the activity pane is zoomed before the form's data returns:\n{zoomed}"
    );
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        frame.contains("Edit FEAT-1"),
        "the form is drawn over the zoomed pane:\n{frame}"
    );
    assert!(
        !frame.contains("\u{2500} Activity \u{b7}"),
        "the panel is not drawn over the form:\n{frame}"
    );
}

/// MOD-115 M2 §7 (T7 repair): a sub-tab's compose area takes every key, so with the list zoomed
/// Notes' `a` draws it over the zoomed list.
#[tokio::test]
async fn a_compose_opened_with_the_list_zoomed_is_on_screen() {
    let mut harness = backlog().await;
    down(&mut harness, TO_FEAT_1).await;
    sub_tab(&mut harness, 4);
    harness.drive_to_end().await;
    press(&mut harness, &["a"]).await;
    let compose = harness.render();
    assert!(
        compose.contains(" New note "),
        "the compose area:\n{compose}"
    );
    press(&mut harness, &["esc", "z"]).await;
    let zoomed = harness.render();
    assert!(
        !zoomed.contains("Notes Prompt"),
        "the list is zoomed:\n{zoomed}"
    );
    press(&mut harness, &["a"]).await;
    let frame = harness.render();
    assert!(
        frame.contains(" New note "),
        "the compose area is drawn:\n{frame}"
    );
}
