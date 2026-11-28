//! The `inference` topic of `hierarchy`.

use super::*;

/// MOD-147 D8: with no row on this box, the workspace's folder is `<home>/workspaces/<slug>`. The
/// walk starts there, a checkout under it is inferred, and no folder row is written for it.
#[tokio::test]
async fn infer_defaults_to_the_workspace_folder_under_home() {
    let backend = demo();
    let home = tempfile::tempdir().expect("a throwaway home");
    let folder = home.path().join("workspaces").join("graphics");
    let core = checkout(&folder, "core", Some(CORE_CLONE_REMOTE));
    create_repo(&backend, "core", Some(CORE_REMOTE)).await;

    let (tree, report) = infer_under(&backend, Some(home.path())).await;

    assert_eq!(report.root, Some(canonical(&folder)));
    assert!(!report.truncated);
    assert_eq!(
        outcome(&report, "core"),
        &InferOutcome::Inferred {
            path: canonical(&core),
            by: MatchedBy::Remote,
        }
    );
    assert_eq!(
        local_path(&tree, "core").map(|row| row.local_path),
        Some(canonical(&core))
    );
    assert!(
        tree.folder_path.is_none(),
        "the default folder is not written as a row"
    );
}

/// MOD-147 D8: no row, and no default folder on disk (or no home at all), walks nothing and is not
/// an error: an absent default folder is the ordinary state of a box.
#[tokio::test]
async fn infer_without_a_row_or_default_folder_walks_nothing() {
    let backend = demo();
    let home = tempfile::tempdir().expect("a throwaway home with no `workspaces`");
    create_repo(&backend, "core", Some(CORE_REMOTE)).await;
    let nothing = InferReport {
        root: None,
        truncated: false,
        repos: Vec::new(),
    };

    let (tree, report) = infer_under(&backend, Some(home.path())).await;
    assert_eq!(report, nothing);
    assert_eq!(local_path(&tree, "core"), None);

    let (_, report) = infer_under(&backend, None).await;
    assert_eq!(report, nothing, "no home directory, no default folder");
}

/// The first failing test of T4: a remote match under the root is stored canonical, under this
/// box, and the report names the root it walked.
#[tokio::test]
async fn inference_writes_one_canonical_row_by_remote() {
    let backend = demo();
    let root = tempfile::tempdir().expect("a throwaway workspace root");
    let core = checkout(root.path(), "src/core", Some(CORE_CLONE_REMOTE));
    create_repo(&backend, "core", Some(CORE_REMOTE)).await;
    set_root(&backend, root.path()).await;

    let (tree, report) = infer(&backend).await;

    assert_eq!(report.root, Some(canonical(root.path())));
    assert!(!report.truncated);
    assert_eq!(
        outcome(&report, "core"),
        &InferOutcome::Inferred {
            path: canonical(&core),
            by: MatchedBy::Remote,
        }
    );
    let row = local_path(&tree, "core").expect("the reply's tree carries the new row");
    assert_eq!(row.local_path, canonical(&core));
    assert_eq!(row.box_id, ids::BOX, "the worker fills in the box");
}

/// A manual row is never replaced (PRD D5): the repo is `AlreadySet`, and the tree still shows the
/// path that was typed, not the checkout the walk would have found.
#[tokio::test]
async fn inference_leaves_a_manual_row_and_reports_it_already_set() {
    let backend = demo();
    let root = tempfile::tempdir().expect("a throwaway workspace root");
    checkout(root.path(), "docs", None);
    // MOD-145 P20: a git repo's manual path is a repository too.
    let elsewhere = root.path().join("elsewhere");
    fs::create_dir(&elsewhere).expect("the manual path exists");
    repo_with_one_commit(&elsewhere);
    let docs = create_repo(&backend, "docs", None).await;
    set_root(&backend, root.path()).await;
    let _ = tree(
        serve(
            &backend,
            &StoreRequest::SetRepoPath {
                project: ids::PROJECT_VULKAN,
                repo: docs,
                path: elsewhere.display().to_string(),
            },
        )
        .await,
    );

    let (tree, report) = infer(&backend).await;

    assert_eq!(outcome(&report, "docs"), &InferOutcome::AlreadySet);
    assert_eq!(
        local_path(&tree, "docs").map(|row| row.local_path),
        Some(canonical(&elsewhere)),
        "the manual row is untouched"
    );
}

/// Two clones of one remote are two candidates, and ambiguity writes nothing (PRD D5).
#[tokio::test]
async fn two_clones_are_ambiguous_and_write_nothing() {
    let backend = demo();
    let root = tempfile::tempdir().expect("a throwaway workspace root");
    checkout(root.path(), "one/core", Some(CORE_CLONE_REMOTE));
    checkout(root.path(), "two/core", Some(CORE_REMOTE));
    create_repo(&backend, "core", Some(CORE_REMOTE)).await;
    set_root(&backend, root.path()).await;

    let (tree, report) = infer(&backend).await;

    assert_eq!(
        outcome(&report, "core"),
        &InferOutcome::Ambiguous { candidates: 2 }
    );
    assert_eq!(local_path(&tree, "core"), None, "nothing was written");
}

/// A root with nothing under it matches nothing.
#[tokio::test]
async fn no_checkout_reports_no_match() {
    let backend = demo();
    let root = tempfile::tempdir().expect("a throwaway workspace root");
    create_repo(&backend, "web", Some("https://example.com/o/web.git")).await;
    set_root(&backend, root.path()).await;

    let (tree, report) = infer(&backend).await;

    assert_eq!(outcome(&report, "web"), &InferOutcome::NoMatch);
    assert_eq!(local_path(&tree, "web"), None);
}

/// A repo with no remote is matched on its name, the second rung (plan D112).
#[tokio::test]
async fn a_name_match_is_inferred_for_a_repo_without_a_remote() {
    let backend = demo();
    let root = tempfile::tempdir().expect("a throwaway workspace root");
    let tools = checkout(root.path(), "tools", None);
    create_repo(&backend, "tools", None).await;
    set_root(&backend, root.path()).await;

    let (tree, report) = infer(&backend).await;

    assert_eq!(
        outcome(&report, "tools"),
        &InferOutcome::Inferred {
            path: canonical(&tools),
            by: MatchedBy::Name,
        }
    );
    assert_eq!(
        local_path(&tree, "tools").map(|row| row.local_path),
        Some(canonical(&tools))
    );
}

/// A root set through a link is stored as its target (F-102), and every path the walk finds is
/// under that target: a link's name never reaches a row.
#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_root_yields_paths_under_its_target() {
    let backend = demo();
    let dir = tempfile::tempdir().expect("a throwaway directory");
    let real = dir.path().join("real");
    fs::create_dir(&real).expect("the real root");
    checkout(&real, "core", Some(CORE_CLONE_REMOTE));
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&real, &link).expect("the link is created");
    create_repo(&backend, "core", Some(CORE_REMOTE)).await;

    let stored = set_root(&backend, &link).await;
    assert_eq!(
        stored.folder_path.map(|row| row.folder_path),
        Some(canonical(&real)),
        "the root is stored as the link's target"
    );

    let (_, report) = infer(&backend).await;
    let InferOutcome::Inferred { path, .. } = outcome(&report, "core") else {
        panic!("the checkout under the target is found: {report:?}");
    };
    assert!(
        path.starts_with(&canonical(&real)),
        "the path is under the target: {path}"
    );
    assert!(
        !Path::new(path)
            .components()
            .any(|part| part.as_os_str() == "link"),
        "the path never walks the link: {path}"
    );
}

/// A legacy row stored as a link (before `SetRepoPath` canonicalised, F-102) still holds the
/// checkout it points at: the walk yields the target, so the held set has to know the row by its
/// target too, or a second repo with the same remote is inferred onto a checkout already owned.
#[cfg(unix)]
#[tokio::test]
async fn a_legacy_link_row_holds_the_checkout_it_points_at() {
    let backend = demo();
    let dir = tempfile::tempdir().expect("a throwaway directory");
    let root = dir.path().join("root");
    fs::create_dir(&root).expect("the root");
    let core = checkout(&root, "core", Some(CORE_CLONE_REMOTE));
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&core, &link).expect("the link is created");
    let owner = create_repo(&backend, "core", Some(CORE_REMOTE)).await;
    create_repo(&backend, "fork", Some(CORE_REMOTE)).await;
    set_root(&backend, &root).await;
    // Straight to the store, past the worker's guard: the row as an older build stored it.
    backend
        .writer()
        .expect("a memory backend writes")
        .upsert_repo_box_path(&RepoBoxPath {
            repo_id: owner,
            box_id: ids::BOX,
            local_path: link.display().to_string(),
            updated_at: Utc::now(),
        })
        .await
        .expect("the legacy row is written");

    let (tree, report) = infer(&backend).await;

    assert_eq!(outcome(&report, "core"), &InferOutcome::AlreadySet);
    assert_eq!(
        outcome(&report, "fork"),
        &InferOutcome::NoMatch,
        "the only checkout is held by `core`'s row"
    );
    assert_eq!(local_path(&tree, "fork"), None, "nothing was written");
}

/// No root on this box: nothing is walked and nothing is reported.
#[tokio::test]
async fn no_root_reports_none_and_walks_nothing() {
    let backend = demo();
    create_repo(&backend, "core", Some(CORE_REMOTE)).await;

    let (_, report) = infer(&backend).await;

    assert_eq!(
        report,
        InferReport {
            root: None,
            truncated: false,
            repos: vec![],
        }
    );
}

/// Inference is idempotent: the second pass finds the row the first wrote and changes nothing.
#[tokio::test]
async fn a_second_pass_changes_nothing() {
    let backend = demo();
    let root = tempfile::tempdir().expect("a throwaway workspace root");
    checkout(root.path(), "src/core", Some(CORE_CLONE_REMOTE));
    create_repo(&backend, "core", Some(CORE_REMOTE)).await;
    set_root(&backend, root.path()).await;

    let (first, _) = infer(&backend).await;
    let (second, report) = infer(&backend).await;

    assert_eq!(outcome(&report, "core"), &InferOutcome::AlreadySet);
    assert_eq!(second, first, "the tree is the one the first pass answered");
}

/// A scan cut short at `MAX_DIRS` infers nothing, not even the match it did see: an unseen second
/// clone would turn it into a wrong single match (plan D113).
#[tokio::test]
async fn a_scan_that_hits_the_cap_infers_nothing() {
    let backend = demo();
    let root = tempfile::tempdir().expect("a throwaway workspace root");
    checkout(root.path(), "core", Some(CORE_CLONE_REMOTE));
    for n in 0..MAX_DIRS {
        fs::create_dir(root.path().join(format!("d{n:05}"))).expect("an empty sibling");
    }
    create_repo(&backend, "core", Some(CORE_REMOTE)).await;
    set_root(&backend, root.path()).await;

    let (tree, report) = infer(&backend).await;

    assert!(report.truncated, "the walk stopped at the cap");
    assert_eq!(outcome(&report, "core"), &InferOutcome::ScanTruncated);
    assert_eq!(local_path(&tree, "core"), None, "nothing was written");
}

/// D134, R-55: the pass is sequential and its held set grows with each write, so of two
/// same-named repos without a remote only the first in tree order takes the one checkout.
#[tokio::test]
async fn a_path_this_pass_writes_is_held_for_the_next_repo() {
    let backend = demo();
    let root = tempfile::tempdir().expect("a throwaway workspace root");
    let tools = checkout(root.path(), "tools", None);
    let first = create_repo(&backend, "tools", None).await;
    let created = tree(
        serve(
            &backend,
            &StoreRequest::CreateProject {
                workspace: ids::WORKSPACE_GRAPHICS,
                slug: "renderer".to_owned(),
                name: "Renderer".to_owned(),
                description: String::new(),
            },
        )
        .await,
    );
    let renderer = created.projects[1].project.id;
    let _ = tree(
        serve(
            &backend,
            &StoreRequest::CreateRepo {
                project: renderer,
                name: "tools".to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
                is_primary: false,
                vcs: Vcs::Git,
            },
        )
        .await,
    );
    set_root(&backend, root.path()).await;

    let (tree, report) = infer(&backend).await;

    let outcomes: Vec<(RepoId, &InferOutcome)> = report
        .repos
        .iter()
        .map(|line| (line.repo, &line.outcome))
        .collect();
    assert_eq!(outcomes.len(), 2, "both repos are reported: {report:?}");
    assert_eq!(outcomes[0].0, first, "the report is in tree order");
    assert_eq!(
        outcomes[0].1,
        &InferOutcome::Inferred {
            path: canonical(&tools),
            by: MatchedBy::Name,
        }
    );
    assert_eq!(
        outcomes[1].1,
        &InferOutcome::NoMatch,
        "the checkout the first repo took is held"
    );
    let rows: Vec<String> = tree
        .projects
        .iter()
        .flat_map(|entry| entry.repos.iter())
        .filter_map(|entry| entry.local_path.as_ref())
        .map(|row| row.local_path.clone())
        .collect();
    assert_eq!(rows, vec![canonical(&tools)], "exactly one row carries it");
}

/// D134: a checkout another repo already owns on this box is never a candidate, even for a repo
/// whose name matches it.
#[tokio::test]
async fn a_checkout_held_by_another_repo_is_not_a_candidate() {
    let backend = demo();
    let root = tempfile::tempdir().expect("a throwaway workspace root");
    let tools = checkout(root.path(), "tools", None);
    let owner = create_repo(&backend, "tools2", None).await;
    let _ = tree(
        serve(
            &backend,
            &StoreRequest::SetRepoPath {
                project: ids::PROJECT_VULKAN,
                repo: owner,
                path: canonical(&tools),
            },
        )
        .await,
    );
    create_repo(&backend, "tools", None).await;
    set_root(&backend, root.path()).await;

    let (tree, report) = infer(&backend).await;

    assert_eq!(outcome(&report, "tools2"), &InferOutcome::AlreadySet);
    assert_eq!(outcome(&report, "tools"), &InferOutcome::NoMatch);
    assert_eq!(local_path(&tree, "tools"), None, "no row for `tools`");
}
