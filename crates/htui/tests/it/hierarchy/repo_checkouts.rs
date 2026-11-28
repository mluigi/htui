//! The `repo_checkouts` topic of `hierarchy`.

use super::*;

/// P21, C35: a folder's edit form has `name` alone: no remote, no branch, no `integrate` row (so
/// `push` is never offered); `Enter` sends the name and nothing else.
#[tokio::test]
async fn a_folder_edit_form_has_its_name_only() {
    let bench = SectionBench::new().await;
    let tree = tree_with_a_folder_and_an_archived_repo(&demo()).await;
    let mut section = picker_section(&bench, tree, Some(HOME));
    // workspace, project, alpha, beta, docs.
    for _ in 0..4 {
        bench.key(&mut section, "j");
    }
    bench.key(&mut section, "e");
    let frame = bench.render_section(&section, 100);
    assert!(field_line(&frame, "name").is_some(), "{frame}");
    for label in ["remote url", "default branch", "integrate"] {
        assert_eq!(field_line(&frame, label), None, "no `{label}`: {frame}");
    }
    assert!(!frame.contains("push"), "{frame}");
    type_at(&bench, &mut section, "2");
    bench.key(&mut section, "enter");
    assert_eq!(
        repo_patch(&bench.drained()),
        RepoPatch {
            name: Some("docs2".to_owned()),
            ..RepoPatch::default()
        }
    );
}

// ---- MOD-145 F3: review fixes A-L3 to A-L9 ----

/// A git repo named `name` in the demo's `htui` project (another workspace's), created through the
/// worker; its id.
async fn repo_of_htui(backend: &Backend, name: &str, remote: Option<&str>) -> RepoId {
    let _ = serve(
        backend,
        &StoreRequest::CreateRepo {
            project: ids::PROJECT_HTUI,
            name: name.to_owned(),
            remote_url: remote.map(str::to_owned),
            default_branch: Some("main".to_owned()),
            is_primary: false,
            vcs: Vcs::Git,
        },
    )
    .await;
    backend
        .writer()
        .expect("a memory backend writes")
        .repos(ids::PROJECT_HTUI)
        .await
        .expect("the repos are read")
        .into_iter()
        .find(|repo| repo.name == name)
        .unwrap_or_else(|| panic!("`{name}` was created"))
        .id
}

/// Review A-L3: a repo the request's project does not list is refused as not found, before
/// anything is written, rather than stored with no registration check.
#[tokio::test]
async fn a_repo_of_another_project_is_not_found() {
    let backend = demo();
    let root = tempfile::tempdir().expect("a throwaway root");
    let plain = root.path().join("plain");
    fs::create_dir(&plain).expect("a plain directory");
    let other = repo_of_htui(&backend, "elsewhere", None).await;

    let (request, message) = refusal(set_repo_path(&backend, other, &plain).await);
    assert_eq!(request, "set_repo_path");
    assert!(
        message.contains(&format!("repo `{other}` not found")),
        "{message}"
    );
    let rows = backend
        .repo_paths(ids::BOX)
        .await
        .expect("the rows are read");
    assert!(
        rows.iter().all(|row| row.repo_id != other),
        "nothing was stored: {rows:?}"
    );
}

/// Review A-L4: a git repo's path whose `.git` does not open is refused with the reason, not with
/// the `git init` advice meant for a directory holding no `.git`.
#[tokio::test]
async fn a_git_path_whose_dot_git_does_not_open_names_the_reason() {
    let backend = demo();
    let root = tempfile::tempdir().expect("a throwaway root");
    let broken = root.path().join("broken");
    fs::create_dir_all(broken.join(".git")).expect("an empty .git");
    let core = create_repo_of(&backend, "core", Vcs::Git).await;
    let typed = broken.display().to_string();

    let (request, message) = refusal(set_repo_path(&backend, core, &broken).await);
    assert_eq!(request, "set_repo_path");
    assert!(
        !message.contains(&htui::hierarchy::not_a_git_repository(&typed)),
        "not the git-init advice: {message}"
    );
    let prefix = htui::hierarchy::git_does_not_open(&typed, "");
    let at = message
        .find(&prefix)
        .unwrap_or_else(|| panic!("the sentence over the typed path: {message}"));
    assert!(
        message.len() > at + prefix.len(),
        "the reason follows: {message}"
    );
}

/// Review A-L5: an archived repo's row on this box, in this workspace or another, does not hold
/// its checkout: a live repo with the same remote is inferred onto it.
#[tokio::test]
async fn an_archived_repos_checkout_is_inferred_for_a_live_repo() {
    const TOOLS_REMOTE: &str = "https://example.com/o/tools.git";
    let backend = demo();
    let root = tempfile::tempdir().expect("a throwaway workspace root");
    let core = checkout(root.path(), "core", Some(CORE_CLONE_REMOTE));
    let tools = checkout(root.path(), "tools", Some(TOOLS_REMOTE));
    // Here: `old`, archived, still has its row on `core`'s checkout.
    let old = create_repo(&backend, "old", Some(CORE_REMOTE)).await;
    let _ = path_set(set_repo_path(&backend, old, &core).await);
    archive(&backend, ids::PROJECT_VULKAN, old).await;
    // Another workspace's project: `tools-old`, archived, still has its row on `tools`.
    let elsewhere = repo_of_htui(&backend, "tools-old", Some(TOOLS_REMOTE)).await;
    let _ = path_set(
        serve(
            &backend,
            &StoreRequest::SetRepoPath {
                project: ids::PROJECT_HTUI,
                repo: elsewhere,
                path: tools.display().to_string(),
            },
        )
        .await,
    );
    archive(&backend, ids::PROJECT_HTUI, elsewhere).await;
    create_repo(&backend, "core", Some(CORE_REMOTE)).await;
    create_repo(&backend, "tools", Some(TOOLS_REMOTE)).await;
    set_root(&backend, root.path()).await;

    let (_, report) = infer(&backend).await;

    assert_eq!(
        outcome(&report, "core"),
        &InferOutcome::Inferred {
            path: canonical(&core),
            by: MatchedBy::Remote,
        }
    );
    assert_eq!(
        outcome(&report, "tools"),
        &InferOutcome::Inferred {
            path: canonical(&tools),
            by: MatchedBy::Remote,
        }
    );
}

/// Review A-L6: a project whose repos are all archived offers its next repo as the primary.
#[tokio::test]
async fn a_project_with_only_archived_repos_offers_the_primary() {
    let bench = SectionBench::new().await;
    let backend = demo();
    let old = create_repo_of(&backend, "old", Vcs::Git).await;
    archive(&backend, ids::PROJECT_VULKAN, old).await;
    let tree = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    let mut section = picker_section(&bench, tree, Some(HOME));
    bench.key(&mut section, "j");
    bench.key(&mut section, "n");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_value(&frame, "primary (y/n)").as_deref(),
        Some("y"),
        "{frame}"
    );
}

/// Review A-L8: a folder holding a git checkout below it is stored, with a hint naming that.
#[tokio::test]
async fn a_folder_holding_a_nested_checkout_is_hinted() {
    let backend = demo();
    let root = tempfile::tempdir().expect("a throwaway root");
    let site = root.path().join("site");
    checkout(&site, "vendor/lib", None);
    let id = create_repo_of(&backend, "site", Vcs::Folder).await;

    let (tree, hint) = path_set(set_repo_path(&backend, id, &site).await);
    assert_eq!(
        hint,
        Some(htui::hierarchy::folder_holds_nested_git(
            &site.display().to_string()
        ))
    );
    assert_eq!(
        local_path(&tree, "site").map(|row| row.local_path),
        Some(canonical(&site)),
        "the hint does not refuse the write"
    );
}

/// Review A-L8: a folder holding the path another repo is registered at on this box is stored,
/// with a hint naming that; the folder's own row is not another repo's.
#[tokio::test]
async fn a_folder_holding_another_registered_repo_is_hinted() {
    let backend = demo();
    let root = tempfile::tempdir().expect("a throwaway root");
    let outer = root.path().join("outer");
    let inner = outer.join("inner");
    fs::create_dir_all(&inner).expect("the directories");
    let notes = create_repo_of(&backend, "notes", Vcs::Folder).await;
    let (_, hint) = path_set(set_repo_path(&backend, notes, &inner).await);
    assert_eq!(hint, None);
    let (_, hint) = path_set(set_repo_path(&backend, notes, &inner).await);
    assert_eq!(hint, None, "its own row is not another repo's");

    let wide = create_repo_of(&backend, "wide", Vcs::Folder).await;
    let (tree, hint) = path_set(set_repo_path(&backend, wide, &outer).await);
    assert_eq!(
        hint,
        Some(htui::hierarchy::folder_holds_registered_repo(
            &outer.display().to_string()
        ))
    );
    assert_eq!(
        local_path(&tree, "wide").map(|row| row.local_path),
        Some(canonical(&outer)),
        "the hint does not refuse the write"
    );
}

/// Review A-L9: `d` on a repo row points at `a`, which archives it.
#[tokio::test]
async fn d_on_a_repo_row_points_at_archive() {
    let bench = SectionBench::new().await;
    let (mut section, _) = three_repos(&bench).await;
    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "d");
    assert!(bench.drained().is_empty(), "nothing is sent");
    assert!(!section.captures_input(), "nothing opens");
    let frame = bench.render_section(&section, 100);
    assert!(
        flat(&frame).contains("repos are not deleted here: `a` archives one"),
        "{frame}"
    );
}

/// Review A-L9: a folder's new-repo form hides `default branch`, which it never sends, and focus
/// skips it; back on `git` the field returns with what it held.
#[tokio::test]
async fn a_new_folder_form_hides_the_branch() {
    let bench = SectionBench::new().await;
    let mut section = new_repo_on_kind(&bench, "notes").await;
    bench.key(&mut section, "right");
    let frame = bench.render_section(&section, 100);
    assert_eq!(field_line(&frame, "default branch"), None, "{frame}");
    assert!(field_line(&frame, "remote url").is_some(), "{frame}");
    // From `kind`: `primary (y/n)`, then `remote url`, past the hidden branch.
    bench.key(&mut section, "up");
    bench.key(&mut section, "up");
    type_at(&bench, &mut section, "x");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_value(&frame, "remote url").as_deref(),
        Some("x"),
        "{frame}"
    );
    bench.key(&mut section, "down");
    bench.key(&mut section, "down");
    bench.key(&mut section, "left");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_value(&frame, "default branch").as_deref(),
        Some("main"),
        "{frame}"
    );
}
