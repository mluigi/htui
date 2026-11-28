//! The `store` topic of `hierarchy`.

use super::*;

/// The tree of one workspace, as the section will render it: the workspace row, this box, the
/// projects in position order, and no root path (the fixture seeds none).
#[tokio::test]
async fn a_hierarchy_read_returns_the_demo_tree() {
    let reply = serve(&demo(), &StoreRequest::Hierarchy(ids::WORKSPACE_GRAPHICS)).await;

    let StoreReply::Hierarchy(Some(tree)) = reply else {
        panic!("a workspace that exists answers a tree: {reply:?}");
    };
    assert_eq!(tree.workspace.slug, "graphics");
    assert_eq!(tree.workspace.id, ids::WORKSPACE_GRAPHICS);
    assert!(
        tree.folder_path.is_none(),
        "the fixture seeds no `workspace_box_path` row"
    );

    let projects: Vec<(&str, i32)> = tree
        .projects
        .iter()
        .map(|entry| (entry.project.slug.as_str(), entry.link.position))
        .collect();
    assert_eq!(projects, vec![("vulkan-tutorials", 0)]);
    assert!(
        tree.projects[0].repos.is_empty(),
        "the fixture seeds no repo"
    );
}

/// The startup scope is the nil workspace, and it has to be an answer rather than a failure.
#[tokio::test]
async fn a_hierarchy_read_of_nil_is_none() {
    let reply = serve(&demo(), &StoreRequest::Hierarchy(WorkspaceId::default())).await;
    assert!(
        matches!(reply, StoreReply::Hierarchy(None)),
        "a workspace that does not exist answers `None`, not a failure: {reply:?}"
    );
}

/// `StoreRequest::name` and `hierarchy::REQUEST_NAMES` are the same fourteen strings in the same
/// order: the section matches a `Failed` reply by name, and the two lists drifting apart would
/// make a refusal land on no one.
#[test]
fn hierarchy_names_are_stable() {
    let requests = [
        StoreRequest::Hierarchy(WorkspaceId::default()),
        StoreRequest::CreateWorkspace {
            slug: String::new(),
            name: String::new(),
            description: String::new(),
        },
        StoreRequest::UpdateWorkspace {
            id: WorkspaceId::default(),
            expected: Utc::now(),
            patch: WorkspacePatch::default(),
        },
        StoreRequest::SetWorkspaceRoot {
            id: WorkspaceId::default(),
            path: String::new(),
        },
        StoreRequest::CreateProject {
            workspace: WorkspaceId::default(),
            slug: String::new(),
            name: String::new(),
            description: String::new(),
        },
        StoreRequest::UpdateProject {
            id: ProjectId::default(),
            expected: Utc::now(),
            patch: ProjectPatch::default(),
        },
        StoreRequest::CreateRepo {
            project: ProjectId::default(),
            name: String::new(),
            remote_url: None,
            default_branch: Some(String::new()),
            is_primary: false,
            vcs: Vcs::Git,
        },
        StoreRequest::UpdateRepo {
            project: ProjectId::default(),
            id: RepoId::default(),
            expected: Utc::now(),
            patch: RepoPatch::default(),
        },
        StoreRequest::SetRepoPath {
            project: ProjectId::default(),
            repo: RepoId::default(),
            path: String::new(),
        },
        StoreRequest::DeleteReach(DeleteTarget::Workspace(WorkspaceId::default())),
        StoreRequest::DeleteWorkspace(WorkspaceId::default()),
        StoreRequest::DeleteProject(ProjectId::default()),
        StoreRequest::InferRepoPaths(WorkspaceId::default()),
        StoreRequest::ArchiveRepo {
            project: ProjectId::default(),
            id: RepoId::default(),
            expected: Utc::now(),
            successor: None,
        },
    ];

    assert_eq!(requests.len(), REQUEST_NAMES.len());
    assert_eq!(REQUEST_NAMES.len(), 14);
    assert_eq!(REQUEST_NAMES[13], "archive_repo");
    for (request, expected) in requests.iter().zip(REQUEST_NAMES) {
        assert_eq!(request.name(), expected);
    }
}

/// `N` creates a workspace **and enters it**: the reply is the new workspace's own tree, which is
/// what the section turns into a `SetScope` (D11). `created_by` is the worker's.
#[tokio::test]
async fn create_workspace_answers_its_own_tree() {
    let backend = demo();
    let tree = tree(
        serve(
            &backend,
            &StoreRequest::CreateWorkspace {
                slug: "ops".to_owned(),
                name: "Ops".to_owned(),
                description: "Operations".to_owned(),
            },
        )
        .await,
    );

    assert_eq!(tree.workspace.slug, "ops");
    assert_eq!(
        tree.workspace.created_by,
        ids::USER,
        "the worker fills in `created_by`; the request never carries a `UserId`"
    );
    assert!(tree.projects.is_empty(), "a new workspace has no projects");
}

/// A project is linked at the end of the workspace, and the catalogue M2 seeds with it is visible
/// through the counts a delete would report.
#[tokio::test]
async fn create_project_links_at_the_end() {
    let backend = demo();
    let tree = tree(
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

    let positions: Vec<(&str, i32)> = tree
        .projects
        .iter()
        .map(|entry| (entry.project.slug.as_str(), entry.link.position))
        .collect();
    assert_eq!(
        positions,
        vec![("vulkan-tutorials", 0), ("renderer", 1)],
        "the new link takes `position = links.len()`"
    );

    let created = tree.projects[1].project.id;
    let reply = serve(
        &backend,
        &StoreRequest::DeleteReach(DeleteTarget::Project(created)),
    )
    .await;
    let StoreReply::DeleteReach(Some(reach)) = reply else {
        panic!("a project that exists has a reach: {reply:?}");
    };
    // M2 D4's catalogue, seeded in `create_project`'s own transaction: five kinds, their five
    // graphs, the fifteen phases and the ten `DEFAULT_TEMPLATES`, plus the link just made.
    assert_eq!(reach.item_kinds, 5);
    assert_eq!(reach.step_graphs, 5);
    assert_eq!(reach.phases, 15);
    assert_eq!(reach.prompt_templates, 10);
    assert_eq!(reach.workspace_links, 1);
}

/// MOD-147 D6 (blueprint V4): a project whose kinds share a prefix with its workspace's scope row
/// still joins, and the answer names the new project and the shared prefixes. Edge 12: a seeded
/// project shares nothing with a seeded scope row (`WS`), so the scope row gets a custom `FEAT`
/// kind first, while it has no member (D5 allows it then).
#[tokio::test]
async fn create_project_answers_the_prefixes_it_shares_with_its_workspace() {
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let shop = tree(
        serve(
            &backend,
            &StoreRequest::CreateWorkspace {
                slug: "shop".to_owned(),
                name: "Shop".to_owned(),
                description: String::new(),
            },
        )
        .await,
    );
    let ws = shop.workspace.id;
    let scope = store
        .scope_project(ws)
        .await
        .expect("read")
        .expect("a workspace has a scope row");
    let graph = store.item_kinds(scope).await.expect("read")[0].default_graph_id;
    store
        .create_item_kind(NewItemKind {
            id: ItemKindId::new(),
            project_id: scope,
            prefix: "FEAT".to_owned(),
            name: "feature".to_owned(),
            description: String::new(),
            default_graph_id: graph,
            position: 1,
        })
        .await
        .expect("no member holds FEAT yet");

    let reply = serve(
        &backend,
        &StoreRequest::CreateProject {
            workspace: ws,
            slug: "api".to_owned(),
            name: "API".to_owned(),
            description: String::new(),
        },
    )
    .await;
    let StoreReply::HierarchyJoined {
        tree,
        project,
        shared_prefixes,
    } = reply
    else {
        panic!("a create answers `HierarchyJoined`: {reply:?}");
    };
    assert_eq!(project, "api");
    assert_eq!(shared_prefixes, ["FEAT"]);
    let slugs: Vec<&str> = tree
        .projects
        .iter()
        .map(|entry| entry.project.slug.as_str())
        .collect();
    assert_eq!(slugs, ["api"], "the project joined anyway");
}

/// MOD-147 D6: a seeded project joining a seeded workspace shares no prefix, so the list is empty.
#[tokio::test]
async fn create_project_sharing_no_prefix_answers_an_empty_list() {
    let reply = serve(
        &demo(),
        &StoreRequest::CreateProject {
            workspace: ids::WORKSPACE_PLATFORM,
            slug: "renderer".to_owned(),
            name: "Renderer".to_owned(),
            description: String::new(),
        },
    )
    .await;
    let StoreReply::HierarchyJoined {
        project,
        shared_prefixes,
        ..
    } = reply
    else {
        panic!("a create answers `HierarchyJoined`: {reply:?}");
    };
    assert_eq!(project, "renderer");
    assert!(shared_prefixes.is_empty(), "{shared_prefixes:?}");
}

/// `p` is the only writer of `is_primary` (D12), and the store demotes the old primary in the same
/// transaction, so the invariant holds without this path ever unsetting a flag.
#[tokio::test]
async fn create_repo_then_p_moves_the_primary() {
    let backend = demo();
    for (name, is_primary) in [("alpha", true), ("beta", false)] {
        let reply = serve(
            &backend,
            &StoreRequest::CreateRepo {
                project: ids::PROJECT_VULKAN,
                name: name.to_owned(),
                remote_url: Some(format!("https://git.invalid/{name}.git")),
                default_branch: Some("main".to_owned()),
                is_primary,
                vcs: Vcs::Git,
            },
        )
        .await;
        let _ = tree(reply);
    }

    let before = tree(serve(&backend, &StoreRequest::Hierarchy(ids::WORKSPACE_GRAPHICS)).await);
    let repos = &before.projects[0].repos;
    assert_eq!(
        repos
            .iter()
            .map(|entry| entry.repo.name.as_str())
            .collect::<Vec<_>>(),
        vec!["alpha", "beta"],
        "repos are ordered by name"
    );
    assert!(repos[0].repo.is_primary && !repos[1].repo.is_primary);

    let beta = &repos[1].repo;
    let after = tree(
        serve(
            &backend,
            &StoreRequest::UpdateRepo {
                project: ids::PROJECT_VULKAN,
                id: beta.id,
                expected: beta.updated_at,
                patch: RepoPatch {
                    is_primary: Some(true),
                    ..RepoPatch::default()
                },
            },
        )
        .await,
    );

    let primaries: Vec<&str> = after.projects[0]
        .repos
        .iter()
        .filter(|entry| entry.repo.is_primary)
        .map(|entry| entry.repo.name.as_str())
        .collect();
    assert_eq!(
        primaries,
        vec!["beta"],
        "the flag moved rather than doubled"
    );
}

/// A CAS miss answers the tree as it is **now** (D7): the editor reloads against it and retries by
/// hand, and nothing is written under the token it edited from.
#[tokio::test]
async fn a_stale_update_answers_the_current_tree() {
    let backend = demo();
    let opened = tree(serve(&backend, &StoreRequest::Hierarchy(ids::WORKSPACE_GRAPHICS)).await);
    let expected = opened.workspace.updated_at;

    let first = serve(
        &backend,
        &StoreRequest::UpdateWorkspace {
            id: ids::WORKSPACE_GRAPHICS,
            expected,
            patch: WorkspacePatch {
                name: Some("Graphics, renamed".to_owned()),
                ..WorkspacePatch::default()
            },
        },
    )
    .await;
    assert_eq!(tree(first).workspace.name, "Graphics, renamed");

    // The same token a second time: someone else got there first, as far as this editor knows.
    let second = serve(
        &backend,
        &StoreRequest::UpdateWorkspace {
            id: ids::WORKSPACE_GRAPHICS,
            expected,
            patch: WorkspacePatch {
                name: Some("Graphics, again".to_owned()),
                ..WorkspacePatch::default()
            },
        },
    )
    .await;
    let StoreReply::HierarchyStale(current) = second else {
        panic!("a stale token answers the current tree: {second:?}");
    };
    assert_eq!(
        current.workspace.name, "Graphics, renamed",
        "the second write did not land"
    );
    assert_ne!(current.workspace.updated_at, expected);
}

/// The guard of D8 through the worker: a real directory is stored canonical, and neither refusal
/// names anything but what was typed. The refusal reaches the caller as `Failed` under the
/// request's own name, with `StoreError::Constraint`'s prefix in front of the sentence.
#[tokio::test]
async fn a_root_is_stored_canonical_and_a_link_is_refused() {
    let backend = demo();
    let dir = tempfile::tempdir().expect("a throwaway directory");
    let canonical = dir.path().canonicalize().expect("the directory resolves");

    let stored = tree(
        serve(
            &backend,
            &StoreRequest::SetWorkspaceRoot {
                id: ids::WORKSPACE_GRAPHICS,
                path: dir.path().display().to_string(),
            },
        )
        .await,
    );
    let row = stored.folder_path.expect("this box's row is in the tree");
    assert_eq!(row.folder_path, canonical.display().to_string());
    assert_eq!(row.box_id, ids::BOX, "the worker fills in the box");

    let missing = dir.path().join("gone");
    let (request, message) = refusal(
        serve(
            &backend,
            &StoreRequest::SetWorkspaceRoot {
                id: ids::WORKSPACE_GRAPHICS,
                path: missing.display().to_string(),
            },
        )
        .await,
    );
    assert_eq!(request, "set_workspace_root");
    assert!(
        message.contains("does not exist on this box"),
        "the refusal is the guard's sentence: {message}"
    );
    assert!(
        message.contains("constraint violated"),
        "`StoreError::Constraint` renders its own prefix: {message}"
    );

    #[cfg(unix)]
    {
        let link = dir.path().join("dangling");
        std::os::unix::fs::symlink(dir.path().join("nowhere-at-all"), &link)
            .expect("the link is created");
        let (request, message) = refusal(
            serve(
                &backend,
                &StoreRequest::SetRepoPath {
                    project: ids::PROJECT_VULKAN,
                    repo: RepoId::default(),
                    path: link.display().to_string(),
                },
            )
            .await,
        );
        assert_eq!(request, "set_repo_path");
        assert!(
            message.contains("is a link to nothing"),
            "the guard answers before the store is touched: {message}"
        );
        assert!(
            !message.contains("nowhere-at-all"),
            "a refusal never names the link's target: {message}"
        );
    }
}

/// A canonical path that is not UTF-8 is refused rather than stored mangled: `to_string_lossy`
/// would put a string naming nothing on disk into `folder_path`. The typed path is valid UTF-8 — it
/// arrived as a `String` — so only what a link resolves to can get here, and the refusal names what
/// was typed and never the target (`R-BOX-4`).
#[cfg(unix)]
#[tokio::test]
async fn a_canonical_path_that_is_not_utf8_is_refused() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let dir = tempfile::tempdir().expect("a throwaway directory");
    let target = dir.path().join(OsStr::from_bytes(b"not\xffutf8"));
    fs::create_dir(&target).expect("a directory whose name is not UTF-8");
    let link = dir.path().join("checkout");
    std::os::unix::fs::symlink(&target, &link).expect("the link is created");

    let (request, message) = refusal(
        serve(
            &demo(),
            &StoreRequest::SetWorkspaceRoot {
                id: ids::WORKSPACE_GRAPHICS,
                path: link.display().to_string(),
            },
        )
        .await,
    );
    assert_eq!(request, "set_workspace_root");
    assert!(
        message.contains("is not valid UTF-8"),
        "the refusal says what is wrong with it: {message}"
    );
    assert!(
        message.contains("checkout"),
        "and names the path as typed: {message}"
    );
    assert!(
        !message.contains("utf8"),
        "a refusal never names a link's target: {message}"
    );
}

/// A box with no row is refused **before** the path is stat'ed: the box refusal is the one that
/// tells the user what is actually wrong, and a `spawn_blocking` on a cold mount is not worth
/// paying to reach a refusal that was already decided.
#[tokio::test]
async fn a_box_with_no_row_is_refused_before_the_path_is_read() {
    let backend = Backend::memory(MemStore::new());
    let (request, message) = refusal(
        serve(
            &backend,
            &StoreRequest::SetWorkspaceRoot {
                id: WorkspaceId::default(),
                path: "/definitely/not/here".to_owned(),
            },
        )
        .await,
    );
    assert_eq!(request, "set_workspace_root");
    assert!(
        message.contains("box `(this box)` not found"),
        "the box is refused, not the path: {message}"
    );
}

// ---- worker: ListDir (MOD-49 T2) ----

/// The listing a reply carries, or a panic naming what came back instead.
#[track_caller]
fn listing(reply: StoreReply) -> DirListing {
    match reply {
        StoreReply::DirListing(listing) => listing,
        other => panic!("expected a listing: {other:?}"),
    }
}

/// `ListDir` for `path`, hidden entries as asked.
fn list(path: &Path, show_hidden: bool) -> StoreRequest {
    StoreRequest::ListDir {
        path: path.display().to_string(),
        show_hidden,
    }
}

/// The names of a listing, in order.
fn listed(listing: &DirListing) -> Vec<&str> {
    listing
        .entries
        .iter()
        .map(|entry| entry.name.as_str())
        .collect()
}

/// MOD-49 P3/P4: the worker lists a directory's subdirectories, in byte order, echoing the path as
/// typed; `.`-entries only when asked (blueprint D1).
#[tokio::test]
async fn list_dir_lists_the_subdirectories_of_a_tempdir() {
    let dir = tempfile::tempdir().expect("a throwaway directory");
    for name in ["beta", "alpha", ".hidden"] {
        fs::create_dir(dir.path().join(name)).expect("the directory is created");
    }
    fs::write(dir.path().join("notes.txt"), b"a file").expect("the file is written");

    let shown = listing(serve(&demo(), &list(dir.path(), false)).await);
    assert_eq!(shown.path, dir.path().display().to_string());
    assert_eq!(listed(&shown), ["alpha", "beta"]);
    assert_eq!(shown.more, 0);

    let hidden = listing(serve(&demo(), &list(dir.path(), true)).await);
    assert_eq!(listed(&hidden), [".hidden", "alpha", "beta"]);
}

/// MOD-49 P3: a refused listing is `Failed { request: "list_dir" }` carrying the guard's sentence
/// about the path as typed.
#[tokio::test]
async fn a_missing_listing_is_refused_by_name() {
    let dir = tempfile::tempdir().expect("a throwaway directory");
    let gone = dir.path().join("gone");

    let (request, message) = refusal(serve(&demo(), &list(&gone, false)).await);
    assert_eq!(request, LIST_DIR);
    assert!(
        message.contains(&gone.display().to_string()),
        "the refusal names the path as typed: {message}"
    );
    assert!(
        message.contains("does not exist on this box"),
        "with the guard's sentence: {message}"
    );
    assert!(
        message.contains("constraint violated"),
        "as a constraint, not a backend failure: {message}"
    );
}

/// `R-BOX-4`: a link is listed under its own name and marked, and nothing in the reply names what
/// it points at.
#[cfg(unix)]
#[tokio::test]
async fn a_link_is_listed_without_its_target() {
    let outer = tempfile::tempdir().expect("a throwaway directory");
    let target = outer.path().join("secret-target-name");
    fs::create_dir(&target).expect("the target directory is created");
    let dir = outer.path().join("listed");
    fs::create_dir(&dir).expect("the listed directory is created");
    std::os::unix::fs::symlink(&target, dir.join("shared")).expect("the link is created");

    let reply = serve(&demo(), &list(&dir, false)).await;
    let debug = format!("{reply:?}");
    assert!(
        !debug.contains("secret-target-name"),
        "a reply never names a link's target: {debug}"
    );
    let shown = listing(reply);
    assert_eq!(listed(&shown), ["shared"]);
    assert!(shown.entries[0].is_link, "a link is marked as one");
}

/// MOD-49 P4: past `LIST_CAP` the reply carries the first `LIST_CAP` names and counts the rest.
#[tokio::test]
async fn a_listing_past_the_cap_reports_the_rest() {
    let dir = tempfile::tempdir().expect("a throwaway directory");
    for n in 0..LIST_CAP + 2 {
        fs::create_dir(dir.path().join(format!("d{n:04}"))).expect("the directory is created");
    }

    let shown = listing(serve(&demo(), &list(dir.path(), false)).await);
    assert_eq!(shown.entries.len(), LIST_CAP);
    assert_eq!(shown.more, 2);
    assert_eq!(shown.entries[0].name, "d0000");
}

/// Blueprint D2: a listing reads this box's filesystem and no store, so it answers offline too.
#[tokio::test]
async fn a_listing_needs_no_store() {
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = CacheStore::open(root.path(), "hierarchy-list-dir", PgStore::schema_version())
        .await
        .expect("a fresh mirror");
    let backend = Backend::Offline {
        cache,
        since: Some(Utc::now()),
    };
    let dir = tempfile::tempdir().expect("a throwaway directory");
    fs::create_dir(dir.path().join("alpha")).expect("the directory is created");

    let reply = serve(&backend, &list(dir.path(), false)).await;
    assert!(
        !format!("{reply:?}").contains(DATABASE_UNREACHABLE),
        "a listing is not an offline refusal: {reply:?}"
    );
    assert_eq!(listed(&listing(reply)), ["alpha"]);
}

/// Blueprint D2: `ListDir` is named `list_dir`, outside the Hierarchy thirteen, so the offline
/// refusal and name-stability pins stay true and the section matches its `Failed` by this name.
#[test]
fn list_dir_is_named_outside_the_hierarchy_thirteen() {
    let request = StoreRequest::ListDir {
        path: "/".to_owned(),
        show_hidden: false,
    };
    assert_eq!(request.name(), LIST_DIR);
    assert_eq!(LIST_DIR, "list_dir");
    assert!(!REQUEST_NAMES.contains(&LIST_DIR));
}

/// The workspace a write's reply re-reads is resolved **before** the write: a project that is
/// linked to nothing has no tree to answer with, and a read that failed after the fact would report
/// `Failed` for a write that applied.
#[tokio::test]
async fn an_unlinked_project_is_refused_before_anything_is_written() {
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let orphan = store
        .create_project(NewProject {
            id: ProjectId::new(),
            slug: "orphan".to_owned(),
            name: "Orphan".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the store creates it");

    let (request, message) = refusal(
        serve(
            &backend,
            &StoreRequest::UpdateProject {
                id: orphan.id,
                expected: orphan.updated_at,
                patch: ProjectPatch {
                    name: Some("Renamed".to_owned()),
                    ..ProjectPatch::default()
                },
            },
        )
        .await,
    );
    assert_eq!(request, "update_project");
    assert!(message.contains("workspace_project"), "{message}");
    assert_eq!(
        store
            .project(orphan.id)
            .await
            .expect("the store answers")
            .expect("the project is there")
            .name,
        "Orphan",
        "the rename did not apply behind a refusal that says it did not"
    );

    let (request, _) = refusal(
        serve(
            &backend,
            &StoreRequest::CreateRepo {
                project: orphan.id,
                name: "alpha".to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
                is_primary: true,
                vcs: Vcs::Git,
            },
        )
        .await,
    );
    assert_eq!(request, "create_repo");
    assert!(
        store
            .repos(orphan.id)
            .await
            .expect("the store answers")
            .is_empty(),
        "and no repo was left behind either"
    );
}

/// A link's position is one past the highest, not the count: after a middle project is deleted the
/// count collides with a position that is still in use, and `workspace_project` has no unique on it.
#[tokio::test]
async fn a_link_takes_one_past_the_highest_position() {
    let backend = demo();
    let second = tree(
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
    assert_eq!(second.projects[1].link.position, 1);

    // The first one goes, leaving a hole at `0` and `renderer` at `1`.
    let _ = serve(&backend, &StoreRequest::DeleteProject(ids::PROJECT_VULKAN)).await;
    let third = tree(
        serve(
            &backend,
            &StoreRequest::CreateProject {
                workspace: ids::WORKSPACE_GRAPHICS,
                slug: "shaders".to_owned(),
                name: "Shaders".to_owned(),
                description: String::new(),
            },
        )
        .await,
    );

    let positions: Vec<(&str, i32)> = third
        .projects
        .iter()
        .map(|entry| (entry.project.slug.as_str(), entry.link.position))
        .collect();
    assert_eq!(
        positions,
        vec![("renderer", 1), ("shaders", 2)],
        "the new link is one past the highest, so no two links share a position"
    );
}

/// The report equals the act (PRD D13): what the warning pane showed is what the delete took. On a
/// memory backend there is no mirror to rebuild.
#[tokio::test]
async fn delete_reach_equals_deleted_reach() {
    let backend = demo();
    let reply = serve(
        &backend,
        &StoreRequest::DeleteReach(DeleteTarget::Project(ids::PROJECT_VULKAN)),
    )
    .await;
    let StoreReply::DeleteReach(Some(counted)) = reply else {
        panic!("a project that exists has a reach: {reply:?}");
    };

    let reply = serve(&backend, &StoreRequest::DeleteProject(ids::PROJECT_VULKAN)).await;
    let StoreReply::Deleted {
        target,
        reach,
        mirror,
    } = reply
    else {
        panic!("a delete answers what it took: {reply:?}");
    };
    assert_eq!(target, DeleteTarget::Project(ids::PROJECT_VULKAN));
    assert_eq!(reach, counted, "the numbers shown are the numbers removed");
    assert_eq!(mirror, MirrorAfterDelete::NoMirror);

    let after = tree(serve(&backend, &StoreRequest::Hierarchy(ids::WORKSPACE_GRAPHICS)).await);
    assert!(
        after.projects.is_empty(),
        "the workspace outlived its only project"
    );

    let gone = serve(
        &backend,
        &StoreRequest::DeleteReach(DeleteTarget::Project(ids::PROJECT_VULKAN)),
    )
    .await;
    assert!(
        matches!(gone, StoreReply::DeleteReach(None)),
        "a target that is already gone answers `None`: {gone:?}"
    );
}

/// A workspace delete takes its links and its box paths and **not** its projects (M1 D4). Its
/// scope row goes with it, counted (MOD-147 A1): the `WS` kind, its graph, two phases and the ten
/// templates. That makes it a project delete as far as the mirror goes, so it rebuilds one like
/// `DeleteProject` does; on a memory backend there is none.
#[tokio::test]
async fn delete_workspace_keeps_its_projects() {
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    // MOD-125 M2 D9: the demo's stopped `RUN_8` would refuse the delete. M3 D6: it has no box, so
    // its way out is the cancel verb (`cancel_stopped_run(None)`), never a bare transition.
    assert!(
        store
            .cancel_stopped_run(ids::RUN_8, None, Utc::now())
            .await
            .expect("the store answers"),
        "the demo's stopped member run is cancelled first"
    );

    let reply = serve(
        &backend,
        &StoreRequest::DeleteWorkspace(ids::WORKSPACE_GRAPHICS),
    )
    .await;
    let StoreReply::Deleted {
        target,
        reach,
        mirror,
    } = reply
    else {
        panic!("a delete answers what it took: {reply:?}");
    };
    assert_eq!(target, DeleteTarget::Workspace(ids::WORKSPACE_GRAPHICS));
    assert_eq!(reach.workspace_links, 1);
    assert_eq!(reach.items, 0, "the demo scope row owns no item");
    assert_eq!(reach.item_kinds, 1, "the scope row's `WS` kind");
    assert_eq!(reach.step_graphs, 1);
    assert_eq!(reach.phases, 2);
    assert_eq!(reach.prompt_templates, 10);
    assert_eq!(mirror, MirrorAfterDelete::NoMirror);

    let after = serve(&backend, &StoreRequest::Hierarchy(ids::WORKSPACE_GRAPHICS)).await;
    assert!(
        matches!(after, StoreReply::Hierarchy(None)),
        "the workspace is gone: {after:?}"
    );
    assert!(
        store
            .project(ids::PROJECT_VULKAN)
            .await
            .expect("the store answers")
            .is_some(),
        "its project survives and stays reachable from other workspaces"
    );
    assert!(
        store
            .project(ids::PROJECT_SCOPE_GRAPHICS)
            .await
            .expect("the store answers")
            .is_none(),
        "its scope row went with it"
    );
}

/// MOD-147 D9: a workspace's scope row resolves to its workspace through `owner_workspace_id`,
/// although it joins no workspace: a scope write on it answers with the workspace's tree.
#[tokio::test]
async fn a_scope_row_resolves_its_workspace() {
    let backend = demo();
    let expected = backend
        .writer()
        .expect("a memory backend writes")
        .project(ids::PROJECT_SCOPE_GRAPHICS)
        .await
        .expect("the store answers")
        .expect("the demo has Graphics' scope row")
        .updated_at;

    let reply = serve(
        &backend,
        &StoreRequest::SetProjectSecretScope {
            id: ids::PROJECT_SCOPE_GRAPHICS,
            expected,
            scope: None,
        },
    )
    .await;

    let StoreReply::SecretScopeWritten {
        project,
        tree,
        outcome,
    } = reply
    else {
        panic!("a scope row's write answers its workspace's tree: {reply:?}");
    };
    assert_eq!(project, ids::PROJECT_SCOPE_GRAPHICS);
    assert_eq!(tree.workspace.id, ids::WORKSPACE_GRAPHICS);
    assert_eq!(outcome, ScopeWrite::Applied);
}

/// MOD-147: the tree lists a workspace's projects through membership, so its scope row, which
/// joins no workspace, is never one of them.
#[tokio::test]
async fn the_tree_never_lists_a_scope_row() {
    let tree = tree(serve(&demo(), &StoreRequest::Hierarchy(ids::WORKSPACE_PLATFORM)).await);
    let projects: Vec<ProjectId> = tree.projects.iter().map(|entry| entry.project.id).collect();
    assert_eq!(projects, vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
}

/// Offline, every one of the thirteen is refused by its own name with the one sentence MOD-25
/// coined: `Backend::writer()` is `None`, so `serve` never reaches the seam.
#[tokio::test]
async fn offline_refuses_every_hierarchy_request_by_name() {
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = CacheStore::open(root.path(), "hierarchy-offline", PgStore::schema_version())
        .await
        .expect("a fresh mirror");
    let backend = Backend::Offline {
        cache,
        since: Some(Utc::now()),
    };

    for (request, name) in hierarchy_requests().into_iter().zip(REQUEST_NAMES) {
        let (refused, message) = refusal(serve(&backend, &request).await);
        assert_eq!(refused, name);
        assert!(
            message.contains(DATABASE_UNREACHABLE),
            "`{name}` is refused with MOD-25's sentence: {message}"
        );
    }
}
