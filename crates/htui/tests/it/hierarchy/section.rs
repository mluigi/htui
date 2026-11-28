//! The `section` topic of `hierarchy`.

use super::*;

/// The demo tree as the section draws it: the workspace line with its root unset, its one project
/// and no repos.
#[tokio::test]
async fn the_demo_tree_renders() {
    let mut harness = hierarchy_over(MemStore::demo()).await;
    insta::assert_snapshot!("demo", harness.render());
}

/// Browse is not a mode: `captures_input` is false there, so the global table still owns `q`
/// (the risk row "a capturing section swallows `q` forever").
#[tokio::test]
async fn q_quits_from_browse() {
    let mut harness = hierarchy_over(MemStore::demo()).await;
    harness.key("q");
    harness.settle().await;
    assert!(
        harness.app().should_quit,
        "Browse binds no `q`, so the global binding takes it"
    );
}

/// MOD-52, MOD-115 M2 D6: inside a half-typed field `q` is a letter, and `ctrl-c` still reaches
/// `global.quit`, because the field and the section pass `CONTROL` chords on to the global table:
/// it opens the leave dialog, and a second one leaves.
#[tokio::test]
async fn ctrl_c_quits_from_a_half_typed_field() {
    let mut harness = hierarchy_over(MemStore::demo()).await.with_leave_dialog();
    harness.key("j");
    harness.key("n");
    harness.settle().await;
    type_into(&mut harness, "vulk");
    harness.key("q");
    harness.settle().await;
    assert!(!harness.app().should_quit, "`q` is a letter here");

    harness.key("ctrl-c");
    harness.settle().await;
    assert!(!harness.app().should_quit, "`ctrl-c` asks first");
    assert_eq!(
        harness
            .app()
            .overlays
            .top()
            .map(htui::ui::overlay::Overlay::id),
        Some(htui::ui::overlay::LeaveDialog::ID),
        "the leave dialog is open over the field"
    );
    harness.key("ctrl-c");
    assert!(harness.app().should_quit, "the second `ctrl-c` leaves");
}

/// Types one key per char, as a user would: the field is the only thing that sees them.
fn type_into(harness: &mut Harness, text: &str) {
    for c in text.chars() {
        harness.key(&c.to_string());
    }
}

/// `n` on a project row opens the repo editor, and from there `l` is a letter: the tab's own
/// section cycle is off for as long as something is being typed (D2).
#[tokio::test]
async fn n_on_a_project_opens_the_repo_editor() {
    let mut harness = hierarchy_over(MemStore::demo()).await;
    harness.key("j");
    harness.key("n");
    harness.settle().await;
    type_into(&mut harness, "l");
    harness.settle().await;

    let frame = harness.render();
    assert!(
        !frame.contains("transport"),
        "`l` typed into the name field instead of cycling to Agents: {frame}"
    );
    insta::assert_snapshot!("editor_repo", frame);
}

/// A CAS miss keeps the editor and its text, moves the token to the row as it is now, and waits for
/// a second `Enter` (D7, PRD D8): retyping is the cost the PRD said not to pay. On a project row
/// since MOD-116 M3 D17 (the workspace row's `e` names the Workspaces tab).
#[tokio::test]
async fn a_stale_reply_keeps_the_typed_text() {
    let bench = SectionBench::new().await;
    let mut section = homed();
    let backend = demo();
    let opened = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(opened.clone()))),
    );
    let _ = bench.drained();

    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "-2");

    // Someone else wrote to the row this editor opened on.
    let current = tree(
        serve(
            &backend,
            &StoreRequest::UpdateProject {
                id: ids::PROJECT_VULKAN,
                expected: opened.projects[0].project.updated_at,
                patch: ProjectPatch {
                    name: Some("Vulkan, renamed".to_owned()),
                    ..ProjectPatch::default()
                },
            },
        )
        .await,
    );
    bench.reply(
        &mut section,
        &StoreReply::HierarchyStale(Box::new(current.clone())),
    );
    insta::assert_snapshot!("stale", bench.render_section(&section, 100));
    let flagged = error_text(&bench, &section, 100);
    assert_eq!(
        flagged.len(),
        1,
        "the CAS miss is the one line in `theme.error`: {flagged:?}"
    );
    assert!(
        flagged[0].starts_with("changed elsewhere since you opened it"),
        "{flagged:?}"
    );

    bench.key(&mut section, "enter");
    let emitted = bench.drained();
    let [
        Action::Store(StoreRequest::UpdateProject {
            expected, patch, ..
        }),
    ] = emitted.as_slice()
    else {
        panic!("`Enter` retries by hand, once: {emitted:?}");
    };
    assert_eq!(
        *expected, current.projects[0].project.updated_at,
        "the retry carries the reloaded row's token, not the one the editor opened on"
    );
    assert_eq!(
        patch.slug.as_deref(),
        Some("vulkan-tutorials-2"),
        "and the text that was typed survived the reload"
    );
}

/// MOD-147 D6: a join that shares prefixes with the workspace leaves one notice line naming them
/// and how the keys print.
#[tokio::test]
async fn a_joined_reply_naming_shared_prefixes_shows_the_notice() {
    let bench = SectionBench::new().await;
    let mut section = homed();
    let opened = demo_tree(&demo(), ids::WORKSPACE_GRAPHICS).await;
    bench.reply(
        &mut section,
        &StoreReply::HierarchyJoined {
            tree: Box::new(opened),
            project: "api".to_owned(),
            shared_prefixes: vec!["FEAT".to_owned(), "FIX".to_owned()],
        },
    );
    let notice = joined_notice("api", "graphics", &["FEAT".to_owned(), "FIX".to_owned()]);
    assert_eq!(
        notice,
        "`api` shares prefixes FEAT, FIX with workspace `graphics`: keys show as `api:FEAT-1` and \
         `@graphics:FEAT-1`"
    );
    let frame = bench.render_section(&section, 160);
    assert!(frame.contains(&notice), "{frame}");
    assert_eq!(
        joined_notice("api", "shop", &["FEAT".to_owned()]),
        "`api` shares prefix FEAT with workspace `shop`: keys show as `api:FEAT-1` and \
         `@shop:FEAT-1`"
    );
}

/// MOD-147 D6: a join that shares nothing says nothing.
#[tokio::test]
async fn a_joined_reply_without_shared_prefixes_shows_no_notice() {
    let bench = SectionBench::new().await;
    let mut section = homed();
    let opened = demo_tree(&demo(), ids::WORKSPACE_GRAPHICS).await;
    bench.reply(
        &mut section,
        &StoreReply::HierarchyJoined {
            tree: Box::new(opened),
            project: "api".to_owned(),
            shared_prefixes: Vec::new(),
        },
    );
    let frame = bench.render_section(&section, 160);
    assert!(
        frame.contains("vulkan-tutorials"),
        "the tree is adopted: {frame}"
    );
    assert!(!frame.contains("shares prefix"), "{frame}");
}

/// The nil startup scope: a pane that names the key that fixes it rather than an empty box: the
/// Workspaces tab's `N` since MOD-116 M3 D17. The shell after its **last** workspace was deleted
/// reaches the same pane through the Workspaces tab's `SetScope` (its
/// `deleting_the_open_workspace_opens_the_first_left` case, `workspaces_manage.rs`).
#[tokio::test]
async fn no_workspace_says_so() {
    let mut harness = hierarchy_over(MemStore::new()).await;
    insta::assert_snapshot!("no_workspace", harness.render());
}

/// `Enter` while the first write is still in flight is refused, as the Browse keys are (D6): the
/// staleness index keeps only the newest request of a kind, so a second send would have the first
/// reply — the one about the write that landed — dropped.
#[tokio::test]
async fn a_second_enter_does_not_resend_the_write() {
    let bench = SectionBench::new().await;
    let mut section = homed();
    let backend = demo();
    let opened = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    bench.reply(&mut section, &StoreReply::Hierarchy(Some(Box::new(opened))));
    let _ = bench.drained();

    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "-2");
    bench.key(&mut section, "enter");
    bench.key(&mut section, "enter");

    let emitted = bench.drained();
    let [Action::Store(StoreRequest::UpdateProject { .. })] = emitted.as_slice() else {
        panic!("two `Enter`s are one write: {emitted:?}");
    };
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still saving the project \u{2014} wait for the store's answer"),
        "and the second one says why it did nothing: {frame}"
    );
}

/// `r` then `d`: the read's tree lands while the delete is being counted, and it must not take the
/// confirmation with it — a reply carries no correlation, so `on_tree` closes an editor and never a
/// delete.
#[tokio::test]
async fn a_tree_that_lands_mid_delete_keeps_the_confirmation() {
    let bench = SectionBench::new().await;
    let mut section = homed();
    let backend = demo();
    let opened = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(opened.clone()))),
    );
    let _ = bench.drained();

    bench.key(&mut section, "j");
    bench.key(&mut section, "d");
    let asked = bench.drained();
    assert!(
        matches!(
            asked.as_slice(),
            [Action::Store(StoreRequest::DeleteReach(
                DeleteTarget::Project(_)
            ))]
        ),
        "`d` counts first: {asked:?}"
    );

    // The read `r` asked for, answered after `d` was pressed.
    bench.reply(&mut section, &StoreReply::Hierarchy(Some(Box::new(opened))));
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("counting rows"),
        "a read is not the answer to a delete: {frame}"
    );

    bench.reply(
        &mut section,
        &StoreReply::DeleteReach(Some(Box::new(DeleteReach {
            items: 1,
            ..DeleteReach::default()
        }))),
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("This deletes project `vulkan-tutorials`"),
        "and the counts still reach the warning they were asked for: {frame}"
    );
}

/// A `delete_reach` that was refused leaves the pane counting forever unless the stage is left:
/// `Counting` binds nothing but `Esc`, so a refusal puts the tree back by itself.
#[tokio::test]
async fn a_refused_count_leaves_the_confirmation() {
    let bench = SectionBench::new().await;
    let mut section = homed();
    let backend = demo();
    let opened = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    bench.reply(&mut section, &StoreReply::Hierarchy(Some(Box::new(opened))));
    let _ = bench.drained();

    bench.key(&mut section, "j");
    bench.key(&mut section, "d");
    assert!(section.captures_input(), "the count started");
    let _ = bench.drained();
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "delete_reach",
            message: "connection closed".to_owned(),
        },
    );

    let frame = bench.render_section(&section, 100);
    assert!(
        !frame.contains("counting rows"),
        "a refused count does not go on counting: {frame}"
    );
    assert!(
        frame.contains("vulkan-tutorials") && !section.captures_input(),
        "the tree is back, where `d` can be pressed again: {frame}"
    );
}

/// An outage that ended: the read that answers clears "hierarchy needs Postgres", and while it is
/// up the keys it refuses say *that* rather than offering the Workspaces tab's `N` against a store
/// that did not answer.
#[tokio::test]
async fn a_refused_read_is_echoed_and_then_cleared() {
    let bench = SectionBench::new().await;
    let mut section = homed();
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "hierarchy",
            message: "connection refused".to_owned(),
        },
    );

    bench.key(&mut section, "e");
    assert!(
        bench.drained().is_empty(),
        "`e` is refused while the store did not answer"
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("connection refused"),
        "the refusal echoes what the store said, not `N` creates one: {frame}"
    );
    assert!(
        !frame.contains("creates one"),
        "`N` is not on offer here: {frame}"
    );

    // The store answers again, and the workspace is simply not there. (`Esc` clears the notice the
    // refusal left; what is under test is the pane, which is not a notice.)
    bench.reply(&mut section, &StoreReply::Hierarchy(None));
    bench.key(&mut section, "esc");
    let frame = bench.render_section(&section, 100);
    assert!(
        !frame.contains("hierarchy needs Postgres"),
        "a read that answered is not an outage: {frame}"
    );
    assert!(frame.contains("no workspace"), "{frame}");
    assert!(
        frame.contains("`N` on the Workspaces tab creates one"),
        "{frame}"
    );
}

/// Offline the tree is one refused read: `Backend::writer()` is `None`, so the section says what is
/// missing instead of rendering a workspace that is not there (E-16).
#[tokio::test]
async fn offline_says_it_needs_postgres() {
    // `App::start` issues `ConnectionInfo` since MOD-15 M6, and over a non-`Memory` backend that
    // read reaches `secret::get_dsn` - the developer's own OS keyring without this guard.
    let _keyring = htui_store::testkit::mock_keyring().await;
    // The mirror outlives the harness: dropping the directory deletes it mid-test.
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = CacheStore::open(root.path(), "hierarchy-section", PgStore::schema_version())
        .await
        .expect("a fresh mirror");
    let mut harness = Harness::over_backend(Backend::Offline {
        cache,
        since: Some(Utc::now()),
    })
    .with_tab(Box::new(SettingsTab::with_sections(vec![
        Box::new(AgentsSection::new()),
        Box::new(homed()),
    ])))
    // `offline · 3s` would age between the render and the next tick.
    .with_store_state("offline \u{b7} 0s", None);
    harness.settle().await;
    harness.key("l");
    harness.settle().await;

    let frame = harness.render();
    assert!(
        frame.contains("hierarchy needs Postgres"),
        "a refused read says what is missing: {frame}"
    );
    insta::assert_snapshot!("offline", frame);
}

/// `p` is the only writer of `is_primary` and it only ever sets it (D12): the store demotes the old
/// primary in the same transaction, so no key in this section can leave a project without one.
#[tokio::test]
async fn p_moves_the_primary() {
    let backend = demo();
    for (name, is_primary) in [("alpha", true), ("beta", false)] {
        let reply = serve(
            &backend,
            &StoreRequest::CreateRepo {
                project: ids::PROJECT_VULKAN,
                name: name.to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
                is_primary,
                vcs: Vcs::Git,
            },
        )
        .await;
        let _ = tree(reply);
    }
    let with_repos = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    let beta = with_repos.projects[0].repos[1].repo.clone();

    let bench = SectionBench::new().await;
    let mut section = homed();
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(with_repos))),
    );
    let _ = bench.drained();

    // Workspace, project, `alpha`, `beta`.
    for _ in 0..3 {
        bench.key(&mut section, "j");
    }
    bench.key(&mut section, "p");

    let emitted = bench.drained();
    let [
        Action::Store(StoreRequest::UpdateRepo {
            project,
            id,
            expected,
            patch,
        }),
    ] = emitted.as_slice()
    else {
        panic!("`p` is one request: {emitted:?}");
    };
    assert_eq!(*project, ids::PROJECT_VULKAN);
    assert_eq!(*id, beta.id);
    assert_eq!(*expected, beta.updated_at, "the row's own CAS token");
    assert_eq!(patch.is_primary, Some(true));
    assert_eq!(
        (&patch.name, &patch.remote_url, &patch.default_branch),
        (&None, &None, &None),
        "`p` writes one column and the editor never writes this one"
    );
}

/// A tree from a workspace the shell is not inside moves the scope (D11): the same arm is what
/// makes a deleted project leave the Backlog.
#[tokio::test]
async fn a_reply_from_another_workspace_moves_the_scope() {
    let bench = SectionBench::new().await;
    let mut section = homed();
    let backend = demo();
    let elsewhere = demo_tree(&backend, ids::WORKSPACE_PLATFORM).await;

    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(elsewhere))),
    );

    let emitted = bench.drained();
    let [Action::SetScope { workspace }] = emitted.as_slice() else {
        panic!("a tree from elsewhere is one `SetScope`: {emitted:?}");
    };
    assert_eq!(workspace.workspace_id, ids::WORKSPACE_PLATFORM);
    assert_eq!(
        workspace
            .projects
            .iter()
            .map(|project| project.slug.as_str())
            .collect::<Vec<_>>(),
        vec!["htui", "agy"],
        "the summary carries the tree's own projects, in position order"
    );
}

/// PRD D13's two confirmations: the counts before the act, then the slug typed by hand. What the
/// warning listed is what the delete then reports having taken (D9).
#[tokio::test]
async fn d_on_a_project_warns_with_counts_then_asks_for_the_slug() {
    let mut harness = hierarchy_over(MemStore::demo()).await;
    harness.key("j");
    harness.key("d");
    harness.settle().await;
    insta::assert_snapshot!("delete_warn", harness.render());

    harness.key("y");
    harness.settle().await;
    insta::assert_snapshot!("delete_typed", harness.render());

    type_into(&mut harness, "vulkan-tutorials");
    harness.key("enter");
    harness.settle().await;

    let frame = harness.render();
    assert!(
        frame.contains("deleted `vulkan-tutorials`"),
        "the notice reports what was taken: {frame}"
    );
    assert!(
        frame.contains("no mirror"),
        "a memory backend has no mirror to rebuild (D10): {frame}"
    );
    assert!(
        harness.app().projects.is_empty(),
        "the tree that came back moved the scope, so the Backlog loses the project too"
    );
    assert_eq!(
        harness.app().top_bar.workspace,
        "Graphics",
        "the workspace outlived its project"
    );
}

/// The second confirmation is the one that counts: anything but the slug deletes nothing, and the
/// stage stays where it was. While it is up, `q` is a letter (flag B, E-9).
#[tokio::test]
async fn a_wrong_slug_deletes_nothing() {
    let mut harness = hierarchy_over(MemStore::demo()).await;
    harness.key("j");
    harness.key("d");
    harness.settle().await;
    harness.key("y");

    harness.key("q");
    assert!(
        !harness.app().should_quit,
        "a typed confirmation swallows what it does not bind"
    );
    harness.key("enter");
    harness.settle().await;

    let frame = harness.render();
    assert!(
        frame.contains("that is not the slug; nothing was deleted"),
        "{frame}"
    );
    assert_eq!(
        harness.app().projects.len(),
        1,
        "nothing was deleted and the scope did not move"
    );

    harness.key("esc");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        !frame.contains("to confirm"),
        "`Esc` leaves the confirmation: {frame}"
    );
    assert!(
        frame.contains("vulkan-tutorials  Vulkan Tutorials"),
        "and the tree is still there: {frame}"
    );
}
