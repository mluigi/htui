//! The `repo_paths` topic of `hierarchy`.

use super::*;

/// MOD-145 P20: a git repo's path must open as a repository, and the refusal names the path as
/// typed; a real repository is stored with no hint.
#[tokio::test]
async fn a_git_repo_path_must_be_a_repository() {
    let backend = demo();
    let root = tempfile::tempdir().expect("a throwaway root");
    let plain = root.path().join("plain");
    fs::create_dir(&plain).expect("a plain directory");
    let core = create_repo_of(&backend, "core", Vcs::Git).await;

    let (request, message) = refusal(set_repo_path(&backend, core, &plain).await);
    assert_eq!(request, "set_repo_path");
    assert!(
        message.contains(&htui::hierarchy::not_a_git_repository(
            &plain.display().to_string()
        )),
        "the refusal is the sentence over the typed path: {message}"
    );
    let after = tree(serve(&backend, &StoreRequest::Hierarchy(ids::WORKSPACE_GRAPHICS)).await);
    assert_eq!(local_path(&after, "core"), None, "nothing was stored");

    let repo = checkout(root.path(), "core", None);
    let (tree, hint) = path_set(set_repo_path(&backend, core, &repo).await);
    assert_eq!(hint, None, "a git repo on a repository has nothing to say");
    assert_eq!(
        local_path(&tree, "core").map(|row| row.local_path),
        Some(canonical(&repo))
    );
}

/// MOD-145 P20: a folder is stored on a plain directory with no hint, and on one holding `.git`
/// with the hint that it could be registered as git.
#[tokio::test]
async fn a_folder_path_is_stored_and_a_git_one_is_hinted() {
    let backend = demo();
    let root = tempfile::tempdir().expect("a throwaway root");
    let plain = root.path().join("notes");
    fs::create_dir(&plain).expect("a plain directory");
    let gitty = root.path().join("site");
    fs::create_dir_all(gitty.join(".git")).expect("a directory holding .git");
    let notes = create_repo_of(&backend, "notes", Vcs::Folder).await;
    let site = create_repo_of(&backend, "site", Vcs::Folder).await;

    let (tree, hint) = path_set(set_repo_path(&backend, notes, &plain).await);
    assert_eq!(hint, None);
    assert_eq!(
        local_path(&tree, "notes").map(|row| row.local_path),
        Some(canonical(&plain))
    );

    let (tree, hint) = path_set(set_repo_path(&backend, site, &gitty).await);
    assert_eq!(
        hint,
        Some(htui::hierarchy::folder_holds_git(
            &gitty.display().to_string()
        ))
    );
    assert_eq!(
        local_path(&tree, "site").map(|row| row.local_path),
        Some(canonical(&gitty)),
        "the hint does not refuse the write"
    );
}

/// MOD-145 P4 through the worker: a folder with a remote is the store's refusal, under the
/// request's own name; a git repo with no branch likewise.
#[tokio::test]
async fn create_repo_answers_the_kind_refusals() {
    let backend = demo();
    let (request, message) = refusal(
        serve(
            &backend,
            &StoreRequest::CreateRepo {
                project: ids::PROJECT_VULKAN,
                name: "notes".to_owned(),
                remote_url: Some("https://git.invalid/notes.git".to_owned()),
                default_branch: None,
                is_primary: false,
                vcs: Vcs::Folder,
            },
        )
        .await,
    );
    assert_eq!(request, "create_repo");
    assert!(
        message.contains(&folder_has_no_git_fields("notes")),
        "{message}"
    );

    let (_, message) = refusal(
        serve(
            &backend,
            &StoreRequest::CreateRepo {
                project: ids::PROJECT_VULKAN,
                name: "core".to_owned(),
                remote_url: None,
                default_branch: None,
                is_primary: false,
                vcs: Vcs::Git,
            },
        )
        .await,
    );
    assert!(message.contains(&git_needs_branch("core")), "{message}");
}

/// MOD-106 on the app path: the project's first live repo comes back primary though the form
/// said `n`; the second does not take the flag.
#[tokio::test]
async fn the_first_repo_is_primary_whatever_the_form_said() {
    let backend = demo();
    create_repo_of(&backend, "notes", Vcs::Folder).await;
    create_repo_of(&backend, "core", Vcs::Git).await;

    let tree = tree(serve(&backend, &StoreRequest::Hierarchy(ids::WORKSPACE_GRAPHICS)).await);
    let rows: Vec<(&str, bool, Vcs)> = tree.projects[0]
        .repos
        .iter()
        .map(|entry| {
            (
                entry.repo.name.as_str(),
                entry.repo.is_primary,
                entry.repo.vcs,
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![("core", false, Vcs::Git), ("notes", true, Vcs::Folder)]
    );
}

/// The tree's repos of `vulkan-tutorials` as `(name, primary, archived)`, in tree order.
fn repo_rows(tree: &HierarchySnapshot) -> Vec<(String, bool, bool)> {
    tree.projects[0]
        .repos
        .iter()
        .map(|entry| {
            (
                entry.repo.name.clone(),
                entry.repo.is_primary,
                entry.repo.archived_at.is_some(),
            )
        })
        .collect()
}

/// MOD-106: `ArchiveRepo` answers the tree with the repo archived, after the live ones, and the
/// named successor primary; the same token again is `HierarchyStale`.
#[tokio::test]
async fn archive_repo_moves_the_primary_and_lists_the_archived_last() {
    let backend = demo();
    let alpha = create_repo_of(&backend, "alpha", Vcs::Git).await;
    create_repo_of(&backend, "beta", Vcs::Git).await;
    let gamma = create_repo_of(&backend, "gamma", Vcs::Git).await;
    let before = tree(serve(&backend, &StoreRequest::Hierarchy(ids::WORKSPACE_GRAPHICS)).await);
    let token = before.projects[0].repos[0].repo.updated_at;
    let archive = StoreRequest::ArchiveRepo {
        project: ids::PROJECT_VULKAN,
        id: alpha,
        expected: token,
        successor: Some(gamma),
    };

    let after = tree(serve(&backend, &archive).await);
    assert_eq!(
        repo_rows(&after),
        vec![
            ("beta".to_owned(), false, false),
            ("gamma".to_owned(), true, false),
            ("alpha".to_owned(), false, true),
        ],
        "the archived repo follows the live ones; the successor is primary"
    );

    let again = serve(&backend, &archive).await;
    let StoreReply::HierarchyStale(current) = again else {
        panic!("a spent token answers the current tree: {again:?}");
    };
    assert_eq!(
        repo_rows(&current),
        repo_rows(&after),
        "nothing more was written"
    );
}

/// MOD-106: a repo a live run holds in its scope is not archived, and the store's sentence reaches
/// the reply as a `Failed` under `archive_repo`.
#[tokio::test]
async fn archive_repo_refuses_a_repo_a_live_run_holds() {
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let core = create_repo_of(&backend, "core", Vcs::Git).await;
    let docs = create_repo_of(&backend, "docs", Vcs::Git).await;
    let item = store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_VULKAN,
            kind_id: vulkan_kind(&store).await,
            title: "holds docs".to_owned(),
            body: String::new(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: None,
        })
        .await
        .expect("an item")
        .id;
    let snapshot = store
        .run(ids::RUN_1)
        .await
        .expect("run")
        .and_then(|run| run.graph_snapshot)
        .expect("RUN_1 carries a snapshot");
    store
        .create_run(NewRun {
            workspace_id: None,
            id: RunId::new(),
            project_id: ids::PROJECT_VULKAN,
            item_id: item,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: ids::USER,
            graph_snapshot: serde_json::from_value(snapshot).expect("RUN_1's snapshot"),
            repo_scope: vec![docs],
            queued_at: Utc::now(),
            batch_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("a queued run");
    let tree = tree(serve(&backend, &StoreRequest::Hierarchy(ids::WORKSPACE_GRAPHICS)).await);
    let token = tree.projects[0]
        .repos
        .iter()
        .find(|entry| entry.repo.id == docs)
        .expect("docs")
        .repo
        .updated_at;

    let (request, message) = refusal(
        serve(
            &backend,
            &StoreRequest::ArchiveRepo {
                project: ids::PROJECT_VULKAN,
                id: docs,
                expected: token,
                successor: Some(core),
            },
        )
        .await,
    );
    assert_eq!(request, "archive_repo");
    assert!(message.contains(&repo_in_use("docs", 1)), "{message}");
}

/// The first kind of `vulkan-tutorials`.
async fn vulkan_kind(store: &MemStore) -> ItemKindId {
    store
        .item_kinds(ids::PROJECT_VULKAN)
        .await
        .expect("the kinds read")
        .first()
        .expect("the project has a kind")
        .id
}

/// MOD-145 P19: a folder is never walked for: it reports `Folder` and gets no row, even with a
/// checkout of its name under the root; a git repo beside it is inferred as before.
#[tokio::test]
async fn inference_skips_folders() {
    let backend = demo();
    let root = tempfile::tempdir().expect("a throwaway workspace root");
    let core = checkout(root.path(), "core", None);
    checkout(root.path(), "notes", None);
    create_repo_of(&backend, "core", Vcs::Git).await;
    create_repo_of(&backend, "notes", Vcs::Folder).await;
    set_root(&backend, root.path()).await;

    let (tree, report) = infer(&backend).await;

    assert_eq!(outcome(&report, "notes"), &InferOutcome::Folder);
    assert_eq!(local_path(&tree, "notes"), None, "no row for the folder");
    assert_eq!(
        outcome(&report, "core"),
        &InferOutcome::Inferred {
            path: canonical(&core),
            by: MatchedBy::Name,
        }
    );
}
