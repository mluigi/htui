//! The `picker` topic of `hierarchy`.

use super::*;

/// `tree` with this box's checkout of repo `repo` at `path`: a synthetic row, as `with_root` is.
fn with_repo_path(mut tree: HierarchySnapshot, repo: &str, path: &str) -> HierarchySnapshot {
    let entry = tree
        .projects
        .iter_mut()
        .flat_map(|project| project.repos.iter_mut())
        .find(|entry| entry.repo.name == repo)
        .unwrap_or_else(|| panic!("`{repo}` is in the tree"));
    entry.local_path = Some(RepoBoxPath {
        repo_id: entry.repo.id,
        box_id: ids::BOX,
        local_path: path.to_owned(),
        updated_at: entry.repo.updated_at,
    });
    tree
}

/// Whether `actions` hold a path write: a repo's, the one `b` writes since MOD-116 M3 D17.
fn writes_a_path(actions: &[Action]) -> bool {
    actions
        .iter()
        .any(|action| matches!(action, Action::Store(StoreRequest::SetRepoPath { .. })))
}

/// The popup over the section (P2, blueprint D14, D18): border, title, header, `> notes/`, the
/// link marked `@`, `+3 more` and the hint, from synthetic replies at `/srv`.
#[tokio::test]
async fn the_picker_renders_over_the_section() {
    let bench = SectionBench::new().await;
    let backend = demo();
    let rooted = with_root(tree_with_two_repos(&backend).await, "/srv");
    let mut section = picker_section(&bench, rooted, None);

    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "b");
    assert_eq!(listings(&bench.drained()), [("/srv".to_owned(), false)]);
    bench.reply(
        &mut section,
        &dirs(
            "/srv",
            &[("htui", false), ("notes", false), ("shared", true)],
            3,
        ),
    );
    bench.key(&mut section, "j");

    assert!(section.captures_input(), "picking captures input (P8)");
    insta::assert_snapshot!("picker", bench.render_section(&section, 100));
}

/// P7: a repo's picker opens on its stored checkout.
#[tokio::test]
async fn b_on_a_repo_row_starts_at_its_stored_path() {
    let bench = SectionBench::new().await;
    let backend = demo();
    let tree = with_root(tree_with_two_repos(&backend).await, "/work");
    let tree = with_repo_path(tree, "alpha", "/work/alpha");
    let mut section = picker_section(&bench, tree, Some("/home/u"));

    // Workspace, project, `alpha`.
    bench.key(&mut section, "j");
    bench.key(&mut section, "j");
    bench.key(&mut section, "b");
    assert_eq!(
        listings(&bench.drained()),
        [("/work/alpha".to_owned(), false)]
    );
}

/// P7: a repo with no checkout here opens on the workspace root on this box.
#[tokio::test]
async fn b_on_a_repo_row_starts_at_the_workspace_root() {
    let bench = SectionBench::new().await;
    let backend = demo();
    let tree = with_root(tree_with_two_repos(&backend).await, "/work");
    let mut section = picker_section(&bench, tree, Some("/home/u"));

    bench.key(&mut section, "j");
    bench.key(&mut section, "j");
    bench.key(&mut section, "b");
    assert_eq!(listings(&bench.drained()), [("/work".to_owned(), false)]);
}

/// P7: nothing stored and no root falls back to `$HOME`.
#[tokio::test]
async fn b_with_nothing_stored_starts_at_home() {
    let bench = SectionBench::new().await;
    let backend = demo();
    let tree = tree_with_two_repos(&backend).await;
    let mut section = picker_section(&bench, tree, Some("/home/u"));

    // A repo row with nothing stored, in a workspace with no root row.
    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "b");
    assert_eq!(listings(&bench.drained()), [("/home/u".to_owned(), false)]);
}

/// P7: and without `$HOME`, `/`.
#[tokio::test]
async fn b_with_no_home_starts_at_the_root() {
    let bench = SectionBench::new().await;
    let backend = demo();
    let tree = tree_with_two_repos(&backend).await;
    let mut section = picker_section(&bench, tree, None);

    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "b");
    assert_eq!(listings(&bench.drained()), [("/".to_owned(), false)]);
}

/// A project row has no path on this box: today's notice, no listing, no picker.
#[tokio::test]
async fn b_on_a_project_row_keeps_its_notice() {
    let bench = SectionBench::new().await;
    let backend = demo();
    let tree = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    let mut section = picker_section(&bench, tree, Some("/home/u"));

    bench.key(&mut section, "j");
    bench.key(&mut section, "b");
    assert!(bench.drained().is_empty(), "nothing is asked for");
    assert!(!section.captures_input(), "no picker opened");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("`b` wants a repo row"), "{frame}");
}

/// The whole flow on a repo row: `l` lists the child, `s` writes the highlighted directory with
/// `SetRepoPath`, and the reply's path lands in the tree with no notice and no inference (D136).
#[tokio::test]
async fn navigating_then_s_writes_the_repo_path() {
    let bench = SectionBench::new().await;
    let backend = demo();
    let rooted = with_root(tree_with_two_repos(&backend).await, "/work");
    let alpha = rooted.projects[0].repos[0].repo.id;
    let mut section = picker_section(&bench, rooted.clone(), Some("/home/u"));

    bench.key(&mut section, "j");
    bench.key(&mut section, "j");
    bench.key(&mut section, "b");
    let _ = bench.drained();
    bench.reply(&mut section, &dirs("/work", &[("core", false)], 0));
    bench.key(&mut section, "l");
    assert_eq!(
        listings(&bench.drained()),
        [("/work/core".to_owned(), false)]
    );
    bench.reply(&mut section, &dirs("/work/core", &[("src", false)], 0));
    bench.key(&mut section, "s");

    let emitted = bench.drained();
    let [
        Action::Store(StoreRequest::SetRepoPath {
            project,
            repo,
            path,
        }),
    ] = emitted.as_slice()
    else {
        panic!("`s` is one write: {emitted:?}");
    };
    assert_eq!(*project, ids::PROJECT_VULKAN);
    assert_eq!(*repo, alpha);
    assert_eq!(path, "/work/core/src");

    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(with_repo_path(
            rooted,
            "alpha",
            "/work/core/src",
        )))),
    );
    assert!(
        inferences(&bench.drained()).is_empty(),
        "a repo path write is not followed by an inference (D136)"
    );
    assert!(!section.captures_input(), "the tree closes the picker");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("/work/core/src"), "{frame}");
    assert!(!frame.contains("stored as"), "{frame}");
}

/// The worker canonicalises on write; a path stored under another name says so, as the editor did.
#[tokio::test]
async fn a_chosen_path_stored_under_another_name_says_so() {
    let bench = SectionBench::new().await;
    let backend = demo();
    let rooted = with_root(tree_with_two_repos(&backend).await, "/work");
    let mut section = picker_section(&bench, rooted.clone(), Some("/home/u"));

    bench.key(&mut section, "j");
    bench.key(&mut section, "j");
    bench.key(&mut section, "b");
    bench.reply(&mut section, &dirs("/work", &[("core", false)], 0));
    bench.key(&mut section, "s");
    assert!(writes_a_path(&bench.drained()));
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(with_repo_path(
            rooted,
            "alpha",
            "/real/core",
        )))),
    );

    assert!(!section.captures_input(), "back to Browse");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("stored as `/real/core`"), "{frame}");
}

/// `Esc` closes the picker and writes nothing.
#[tokio::test]
async fn esc_closes_the_picker_and_writes_nothing() {
    let bench = SectionBench::new().await;
    let backend = demo();
    let tree = tree_with_two_repos(&backend).await;
    let mut section = picker_section(&bench, tree, Some("/home/u"));

    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "b");
    bench.reply(&mut section, &dirs("/home/u", &[("srv", false)], 0));
    assert!(section.captures_input());
    bench.key(&mut section, "esc");

    assert!(!writes_a_path(&bench.drained()), "nothing is written");
    assert!(!section.captures_input(), "Browse again");
    let frame = bench.render_section(&section, 100);
    assert!(!frame.contains("srv/"), "the popup is gone: {frame}");
}

/// P9: a listing of a path the picker no longer wants is not drawn.
#[tokio::test]
async fn a_listing_for_another_path_is_ignored() {
    let bench = SectionBench::new().await;
    let backend = demo();
    let rooted = with_root(tree_with_two_repos(&backend).await, "/srv");
    let mut section = picker_section(&bench, rooted, None);

    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "b");
    bench.reply(&mut section, &dirs("/elsewhere", &[("stray", false)], 0));
    let frame = bench.render_section(&section, 100);
    assert!(!frame.contains("stray"), "{frame}");
    assert!(frame.contains("reading"), "still reading `/srv`: {frame}");
}

/// P7: a refused listing shows in the popup, and `h` still climbs out of it.
#[tokio::test]
async fn a_refused_listing_shows_in_the_picker_and_h_still_goes_up() {
    let bench = SectionBench::new().await;
    let backend = demo();
    let rooted = with_root(tree_with_two_repos(&backend).await, "/srv/gone");
    let mut section = picker_section(&bench, rooted, None);

    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "b");
    let _ = bench.drained();
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: LIST_DIR,
            message: "constraint violated: `/srv/gone` does not exist on this box".to_owned(),
        },
    );
    assert!(section.captures_input(), "the picker stays open");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("`/srv/gone` does not exist on this box"),
        "{frame}"
    );

    bench.key(&mut section, "h");
    assert_eq!(listings(&bench.drained()), [("/srv".to_owned(), false)]);
}

/// P6: a bracketed paste opens go-to holding the pasted path, and `Enter` lists it.
#[tokio::test]
async fn a_paste_opens_go_to_with_the_pasted_path() {
    let bench = SectionBench::new().await;
    let backend = demo();
    let tree = tree_with_two_repos(&backend).await;
    let mut section = picker_section(&bench, tree, None);

    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "b");
    let _ = bench.drained();
    assert_eq!(bench.paste(&mut section, "/srv/htui\n"), Handled::Consumed);
    bench.key(&mut section, "enter");
    assert_eq!(
        listings(&bench.drained()),
        [("/srv/htui".to_owned(), false)]
    );
}

/// P11: a listing is a read, so nothing is in flight while picking, and `i` after `Esc` is sent.
#[tokio::test]
async fn a_listing_is_not_a_write_in_flight() {
    let bench = SectionBench::new().await;
    let backend = demo();
    let tree = tree_with_two_repos(&backend).await;
    let mut section = picker_section(&bench, tree, None);

    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "b");
    assert!(section.captures_input(), "the picker is open");
    assert!(
        !bench
            .render_section(&section, 100)
            .contains("wait for the store")
    );
    assert!(!bench.key_hint(&section).contains('\u{2026}'));
    bench.key(&mut section, "esc");
    let _ = bench.drained();
    bench.key(&mut section, "i");
    assert_eq!(
        inferences(&bench.drained()),
        vec![ids::WORKSPACE_GRAPHICS],
        "`i` is not refused"
    );
}

/// Blueprint H-4, D15: a `CONTROL` chord passes the picker, so `ctrl-c` still quits.
#[tokio::test]
async fn ctrl_c_passes_through_the_picker() {
    let bench = SectionBench::new().await;
    let backend = demo();
    let tree = tree_with_two_repos(&backend).await;
    let mut section = picker_section(&bench, tree, None);

    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "b");
    assert!(section.captures_input(), "the picker is open");
    assert_eq!(bench.key(&mut section, "ctrl-c"), Handled::Pass);
}

/// Blueprint H-4, D15: every unbound key is swallowed, so `q` can't quit mid-pick.
#[tokio::test]
async fn the_picker_swallows_q() {
    let bench = SectionBench::new().await;
    let backend = demo();
    let tree = tree_with_two_repos(&backend).await;
    let mut section = picker_section(&bench, tree, None);

    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "b");
    assert_eq!(bench.key(&mut section, "q"), Handled::Consumed);
    assert!(section.captures_input(), "still picking");
}

/// A demo store with this box's root of `graphics` at `root`, and one repo, `alpha`, with no
/// checkout here: its picker starts at the root (P7).
async fn rooted_store(root: &str) -> MemStore {
    let store = MemStore::demo();
    store
        .upsert_workspace_box_path(&WorkspaceBoxPath {
            workspace_id: ids::WORKSPACE_GRAPHICS,
            box_id: ids::BOX,
            folder_path: root.to_owned(),
            updated_at: Utc::now(),
        })
        .await
        .expect("the root is seeded");
    let _ = create_repo(&Backend::memory(store.clone()), "alpha", None).await;
    store
}

/// The real worker end to end (P1, P8): `b` on a repo lists the stored root, `l` opens a directory
/// instead of cycling to Agents, `h` comes back to it, and `S` stores the canonical path in the
/// tree.
#[tokio::test]
async fn picking_in_the_shell_lists_the_root_and_keeps_h_and_l() {
    let dir = tempfile::tempdir().expect("a throwaway directory");
    for name in ["alpha", "beta"] {
        fs::create_dir(dir.path().join(name)).expect("the directory is created");
    }
    // MOD-145 P20: `alpha` is a git repo, so its checkout is a repository; `.git` is hidden.
    repo_with_one_commit(&dir.path().join("alpha"));
    let root = canonical(dir.path());
    let mut harness = hierarchy_over(rooted_store(&root).await)
        .await
        .size(200, 30);

    harness.key("j");
    harness.key("j");
    harness.key("b");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains("alpha/") && frame.contains("beta/"),
        "{frame}"
    );

    harness.key("l");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        !frame.contains("transport"),
        "`l` opened `alpha` instead of cycling to Agents: {frame}"
    );
    assert!(frame.contains("no directories here"), "{frame}");

    harness.key("h");
    harness.settle().await;
    let frame = harness.render();
    assert!(frame.contains("\u{258c}alpha/"), "back on `alpha`: {frame}");

    harness.key("l");
    harness.settle().await;
    harness.key("S");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        !frame.contains("Esc cancel"),
        "the tree closed the picker: {frame}"
    );
    assert!(
        frame.contains(&format!("{root}/alpha")),
        "the canonical path is in the tree: {frame}"
    );
}

/// Blueprint B-6, D8: a directory removed between the listing and the choice is refused by the
/// worker's guard, on the status line, and the picker stays open for another choice.
#[tokio::test]
async fn a_directory_gone_before_the_choice_is_refused_on_the_status_line() {
    let dir = tempfile::tempdir().expect("a throwaway directory");
    for name in ["alpha", "beta"] {
        fs::create_dir(dir.path().join(name)).expect("the directory is created");
    }
    let root = canonical(dir.path());
    let mut harness = hierarchy_over(rooted_store(&root).await)
        .await
        .size(200, 30);

    harness.key("j");
    harness.key("j");
    harness.key("b");
    harness.settle().await;
    fs::remove_dir(dir.path().join("beta")).expect("the directory is removed");
    harness.key("j");
    harness.key("s");
    harness.settle().await;

    let frame = harness.render();
    assert!(
        frame.contains("set_repo_path: constraint violated"),
        "{frame}"
    );
    assert!(frame.contains("does not exist on this box"), "{frame}");
    assert!(
        frame.contains("\u{258c}beta/"),
        "the picker is still open: {frame}"
    );
}
