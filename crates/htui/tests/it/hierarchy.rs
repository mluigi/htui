//! `Settings > Hierarchy`, from the worker side out (MOD-15 milestone 3, D14).
//!
//! The worker half drives [`htui::store_worker::serve`] directly over a `Backend`, which is how
//! `try_serve`'s reads are already exercised without a runtime: one request in, one reply out, no
//! channels and no shell. The section half lives below the divider and goes through `Harness`.
#![cfg(feature = "testkit")]

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use chrono::Utc;
use htui::app::{Action, Handled};
use htui::hierarchy::{
    HierarchySnapshot, InferOutcome, InferReport, MirrorAfterDelete, REQUEST_NAMES, RepoInference,
    ScopeWrite, workspace_delete_warning,
};
use htui::store_worker::{LIST_CAP, LIST_DIR, StoreReply, StoreRequest, serve};
use htui::testkit::{Harness, SectionBench};
use htui::ui::Theme;
use htui::ui::tabs::settings::hierarchy::joined_notice;
use htui::ui::tabs::settings::{AgentsSection, HierarchySection, SettingsSection, SettingsTab};
use htui_core::fixtures::ids;
use htui_core::model::{
    IntegrateMode, ItemId, ItemKindId, NewItem, NewItemKind, NewProject, NewRun, ProjectId,
    ProjectPatch, RepoBoxPath, RepoId, RepoPatch, RunId, RunMode, Vcs, WorkspaceBoxPath,
    WorkspaceId, WorkspacePatch,
};
use htui_core::root_path::{DirEntry, DirListing};
use htui_core::store::{DeleteReach, DeleteTarget, MemStore, ReadStore, WriteStore};
use htui_core::store::{folder_has_no_git_fields, git_needs_branch, repo_in_use};
use htui_orch::infer::{MAX_DIRS, MatchedBy};
use htui_orch::isolate::git::testkit::repo_with_one_commit;
use htui_store::{Backend, CacheStore, DATABASE_UNREACHABLE, PgStore};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::{Terminal, TerminalOptions, Viewport};

/// The demo world behind a memory backend: a `Writer::Memory`, a `this_user` and a `this_box`.
fn demo() -> Backend {
    Backend::memory(MemStore::demo())
}

/// The tree a reply carries, or a panic naming what came back instead. A join's answer
/// (`HierarchyJoined`, MOD-147 D6) carries one too.
#[track_caller]
fn tree(reply: StoreReply) -> HierarchySnapshot {
    match reply {
        StoreReply::Hierarchy(Some(tree))
        | StoreReply::HierarchyJoined { tree, .. }
        | StoreReply::HierarchyPathSet { tree, .. } => *tree,
        other => panic!("expected a tree: {other:?}"),
    }
}

/// The `Failed` reply's `(request, message)`, or a panic naming what came back instead.
#[track_caller]
fn refusal(reply: StoreReply) -> (&'static str, String) {
    match reply {
        StoreReply::Failed { request, message } => (request, message),
        other => panic!("expected a refusal: {other:?}"),
    }
}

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

/// One of each of the fourteen, in `REQUEST_NAMES` order. The ids are nil where the request never
/// reaches a store.
fn hierarchy_requests() -> Vec<StoreRequest> {
    vec![
        StoreRequest::Hierarchy(WorkspaceId::default()),
        StoreRequest::CreateWorkspace {
            slug: "ops".to_owned(),
            name: "Ops".to_owned(),
            description: String::new(),
        },
        StoreRequest::UpdateWorkspace {
            id: WorkspaceId::default(),
            expected: Utc::now(),
            patch: WorkspacePatch::default(),
        },
        StoreRequest::SetWorkspaceRoot {
            id: WorkspaceId::default(),
            path: "/srv/htui".to_owned(),
        },
        StoreRequest::CreateProject {
            workspace: WorkspaceId::default(),
            slug: "renderer".to_owned(),
            name: "Renderer".to_owned(),
            description: String::new(),
        },
        StoreRequest::UpdateProject {
            id: ProjectId::default(),
            expected: Utc::now(),
            patch: ProjectPatch::default(),
        },
        StoreRequest::CreateRepo {
            project: ProjectId::default(),
            name: "alpha".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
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
            path: "/srv/htui".to_owned(),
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
    ]
}

// ---- inference (MOD-7 milestone 4, T4; plan D114, D116, D124) ----
//
// Every checkout is a real repository built by `repo_with_one_commit` with `gix` alone, and its
// remote is a `[remote "origin"]` section appended to `.git/config` by hand (D131): no `git` binary.

/// The remote every `core` in this file is registered with.
const CORE_REMOTE: &str = "https://example.com/o/core.git";

/// The same repository as [`CORE_REMOTE`], spelled the way a clone over SSH records it.
const CORE_CLONE_REMOTE: &str = "git@example.com:o/core";

/// A repo named `name` in `vulkan-tutorials`, created through the worker; its id.
async fn create_repo(backend: &Backend, name: &str, remote: Option<&str>) -> RepoId {
    let created = tree(
        serve(
            backend,
            &StoreRequest::CreateRepo {
                project: ids::PROJECT_VULKAN,
                name: name.to_owned(),
                remote_url: remote.map(str::to_owned),
                default_branch: Some("main".to_owned()),
                is_primary: false,
                vcs: Vcs::Git,
            },
        )
        .await,
    );
    created.projects[0]
        .repos
        .iter()
        .find(|entry| entry.repo.name == name)
        .expect("the new repo is in the tree")
        .repo
        .id
}

/// A real repository at `root/rel`, with `remote` as its `origin` when given.
fn checkout(root: &Path, rel: &str, remote: Option<&str>) -> PathBuf {
    let dir = root.join(rel);
    fs::create_dir_all(&dir).expect("the checkout's directory is created");
    repo_with_one_commit(&dir);
    if let Some(url) = remote {
        let mut config = fs::OpenOptions::new()
            .append(true)
            .open(dir.join(".git").join("config"))
            .expect("the repository's config opens");
        write!(
            config,
            "[remote \"origin\"]\n\turl = {url}\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n"
        )
        .expect("the remote is written");
    }
    dir
}

/// `Graphics`' root on this box, through the worker (and so through its guard).
async fn set_root(backend: &Backend, dir: &Path) -> HierarchySnapshot {
    tree(
        serve(
            backend,
            &StoreRequest::SetWorkspaceRoot {
                id: ids::WORKSPACE_GRAPHICS,
                path: dir.display().to_string(),
            },
        )
        .await,
    )
}

/// The tree and the report an inference answers, or a panic naming what came back instead.
#[track_caller]
fn inferred(reply: StoreReply) -> (HierarchySnapshot, InferReport) {
    match reply {
        StoreReply::RepoPathsInferred { tree, report } => (*tree, report),
        other => panic!("expected an inference: {other:?}"),
    }
}

/// One `InferRepoPaths` over `Graphics`, with no home directory: a test never reads the real
/// `~/workspaces` (MOD-147 V10).
async fn infer(backend: &Backend) -> (HierarchySnapshot, InferReport) {
    infer_under(backend, None).await
}

/// One `InferRepoPaths` over `Graphics` with `home` as the home directory the default workspace
/// folder hangs off (MOD-147 D8).
async fn infer_under(backend: &Backend, home: Option<&Path>) -> (HierarchySnapshot, InferReport) {
    let request = StoreRequest::InferRepoPaths(ids::WORKSPACE_GRAPHICS);
    inferred(
        htui::hierarchy::serve_with_home(backend, &request, home)
            .await
            .unwrap_or_else(|err| panic!("the inference is served: {err}")),
    )
}

/// What the report says about the repo named `name`.
#[track_caller]
fn outcome<'a>(report: &'a InferReport, name: &str) -> &'a InferOutcome {
    &report
        .repos
        .iter()
        .find(|line| line.name == name)
        .unwrap_or_else(|| panic!("`{name}` is in the report: {report:?}"))
        .outcome
}

/// This box's row for the repo named `name`, as the tree shows it.
#[track_caller]
fn local_path(tree: &HierarchySnapshot, name: &str) -> Option<RepoBoxPath> {
    tree.projects
        .iter()
        .flat_map(|entry| entry.repos.iter())
        .find(|entry| entry.repo.name == name)
        .unwrap_or_else(|| panic!("`{name}` is in the tree"))
        .local_path
        .clone()
}

/// `path`, canonical, as the worker stores it.
fn canonical(path: &Path) -> String {
    path.canonicalize()
        .expect("the path resolves")
        .into_os_string()
        .into_string()
        .expect("a tempdir path is UTF-8")
}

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

// ---- MOD-145 T7: registration checks, the app path of MOD-106, archive, folders ----

/// The `HierarchyPathSet` a path write answers: its tree and hint, or a panic naming what came
/// back instead.
#[track_caller]
fn path_set(reply: StoreReply) -> (HierarchySnapshot, Option<String>) {
    match reply {
        StoreReply::HierarchyPathSet { tree, hint } => (*tree, hint),
        other => panic!("expected a path write's answer: {other:?}"),
    }
}

/// A repo of `vcs` named `name` in `vulkan-tutorials`, created through the worker; its id. A
/// folder carries no remote and no branch.
async fn create_repo_of(backend: &Backend, name: &str, vcs: Vcs) -> RepoId {
    let created = tree(
        serve(
            backend,
            &StoreRequest::CreateRepo {
                project: ids::PROJECT_VULKAN,
                name: name.to_owned(),
                remote_url: None,
                default_branch: vcs.is_git().then(|| "main".to_owned()),
                is_primary: false,
                vcs,
            },
        )
        .await,
    );
    created.projects[0]
        .repos
        .iter()
        .find(|entry| entry.repo.name == name)
        .expect("the new repo is in the tree")
        .repo
        .id
}

/// One `SetRepoPath` for `repo` of `vulkan-tutorials`.
async fn set_repo_path(backend: &Backend, repo: RepoId, path: &Path) -> StoreReply {
    serve(
        backend,
        &StoreRequest::SetRepoPath {
            project: ids::PROJECT_VULKAN,
            repo,
            path: path.display().to_string(),
        },
    )
    .await
}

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

// -------------------------------------------------------------------------------------------
// ---- section (T3) ----
//
// The same tree from the other end: a `Harness` for the frames a user sees and a `SectionBench`
// for the keys and replies a frame cannot show (a request that was emitted, a scope that moved).
// -------------------------------------------------------------------------------------------

/// The home every section here runs under (review M1): the frames read
/// `~/workspaces/graphics (default)` whatever the home of the box running them.
const HOME: &str = "/home/u";

/// A section with its home fixed at [`HOME`].
fn homed() -> HierarchySection {
    HierarchySection::new().with_home(Some(HOME))
}

/// A settled Settings tab over `store`, both sections registered and the strip already cycled onto
/// `Hierarchy` — the product's own registration order (D4), so `l` is what reaches this section.
async fn hierarchy_over(store: MemStore) -> Harness {
    let mut harness = Harness::over(store).with_tab(Box::new(SettingsTab::with_sections(vec![
        Box::new(AgentsSection::new()),
        Box::new(homed()),
    ])));
    harness.settle().await;
    harness.key("l");
    harness.settle().await;
    harness
}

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

/// The same, one section wide.
fn type_at(bench: &SectionBench, section: &mut dyn SettingsSection, text: &str) {
    for c in text.chars() {
        bench.key(section, &c.to_string());
    }
}

/// One section drawn into a `width`x30 buffer.
///
/// [`SectionBench::render_section`] answers text, and the two things below are *styles*: a warning
/// that is not in `theme.error` reads as a row of the tree, and a snapshot records symbols only.
fn drawn(bench: &SectionBench, section: &dyn SettingsSection, width: u16) -> Buffer {
    let area = Rect::new(0, 0, width, 30);
    let mut terminal = Terminal::with_options(
        TestBackend::new(width, 30),
        TerminalOptions {
            viewport: Viewport::Fixed(area),
        },
    )
    .expect("a test terminal");
    let ctx = bench.ctx();
    terminal
        .draw(|frame| section.render(frame, frame.area(), &ctx))
        .expect("the section draws");
    terminal.backend().buffer().clone()
}

/// What the section drew in the theme's error colour, one entry per row that has any.
fn error_text(bench: &SectionBench, section: &dyn SettingsSection, width: u16) -> Vec<String> {
    let error = Theme::default().error.fg.unwrap_or(Color::Reset);
    let buffer = drawn(bench, section, width);
    (0..buffer.area.height)
        .filter_map(|y| {
            let text: String = (0..width)
                .filter(|x| buffer[(*x, y)].fg == error)
                .map(|x| buffer[(x, y)].symbol())
                .collect();
            let text = text.trim().to_owned();
            (!text.is_empty()).then_some(text)
        })
        .collect()
}

/// The demo tree behind a `SectionBench`, as the worker assembles it.
async fn demo_tree(backend: &Backend, workspace: WorkspaceId) -> HierarchySnapshot {
    tree(serve(backend, &StoreRequest::Hierarchy(workspace)).await)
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

// ---- section: inference (MOD-7 milestone 4, T4; plan D114, D117; blueprint D136-D138) ----

/// `tree` with a root on this box at `path`: a synthetic row, since the section never stats one.
fn with_root(mut tree: HierarchySnapshot, path: &str) -> HierarchySnapshot {
    tree.folder_path = Some(WorkspaceBoxPath {
        workspace_id: tree.workspace.id,
        box_id: ids::BOX,
        folder_path: path.to_owned(),
        updated_at: tree.workspace.updated_at,
    });
    tree
}

/// The `InferRepoPaths` requests among `actions`, by workspace.
fn inferences(actions: &[Action]) -> Vec<WorkspaceId> {
    actions
        .iter()
        .filter_map(|action| match action {
            Action::Store(StoreRequest::InferRepoPaths(ws)) => Some(*ws),
            _ => None,
        })
        .collect()
}

/// `vulkan-tutorials` with `alpha` (primary) and `beta`, as `p_moves_the_primary` builds it.
async fn tree_with_two_repos(backend: &Backend) -> HierarchySnapshot {
    for (name, is_primary) in [("alpha", true), ("beta", false)] {
        let reply = serve(
            backend,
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
    demo_tree(backend, ids::WORKSPACE_GRAPHICS).await
}

/// `i` asks the worker to infer the scope's workspace, once (D114).
#[tokio::test]
async fn i_sends_infer_repo_paths_for_the_scope() {
    let bench = SectionBench::new().await;
    let mut section = homed();
    let backend = demo();
    let opened = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    bench.reply(&mut section, &StoreReply::Hierarchy(Some(Box::new(opened))));
    let _ = bench.drained();

    bench.key(&mut section, "i");

    let emitted = bench.drained();
    assert!(
        matches!(
            emitted.as_slice(),
            [Action::Store(StoreRequest::InferRepoPaths(ws))] if *ws == ids::WORKSPACE_GRAPHICS
        ),
        "`i` is one request for the scope's workspace: {emitted:?}"
    );
}

/// `i` is a write, so it is refused while another write is in flight, as the other write keys are.
#[tokio::test]
async fn i_is_refused_while_a_write_is_in_flight() {
    let backend = demo();
    let with_repos = tree_with_two_repos(&backend).await;
    let bench = SectionBench::new().await;
    let mut section = homed();
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(with_repos))),
    );
    let _ = bench.drained();

    for _ in 0..3 {
        bench.key(&mut section, "j");
    }
    bench.key(&mut section, "p");
    let _ = bench.drained();
    bench.key(&mut section, "i");

    assert!(
        bench.drained().is_empty(),
        "no second request while `p` is in flight"
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still saving the repo \u{2014} wait for the store's answer"),
        "and the refusal names the write it is waiting for: {frame}"
    );
}

/// A new repo on a workspace with no root here has nothing to walk, so it is not followed (D136).
#[tokio::test]
async fn a_new_repo_on_a_workspace_without_a_root_is_not_followed() {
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
    bench.key(&mut section, "n");
    type_at(&bench, &mut section, "core");
    bench.key(&mut section, "enter");
    let emitted = bench.drained();
    assert!(
        matches!(
            emitted.as_slice(),
            [Action::Store(StoreRequest::CreateRepo { .. })]
        ),
        "`Enter` creates the repo: {emitted:?}"
    );

    bench.reply(&mut section, &StoreReply::Hierarchy(Some(Box::new(opened))));

    let emitted = bench.drained();
    assert!(
        inferences(&emitted).is_empty(),
        "no root on this box, no inference: {emitted:?}"
    );
}

/// A new repo on a workspace with a root here is followed by exactly one inference (D136).
#[tokio::test]
async fn a_new_repo_on_a_workspace_with_a_root_is_followed_by_one_inference() {
    let bench = SectionBench::new().await;
    let mut section = homed();
    let backend = demo();
    let opened = with_root(
        demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await,
        "/srv/htui",
    );
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(opened.clone()))),
    );
    let _ = bench.drained();

    bench.key(&mut section, "j");
    bench.key(&mut section, "n");
    type_at(&bench, &mut section, "core");
    bench.key(&mut section, "enter");
    let emitted = bench.drained();
    assert!(
        matches!(
            emitted.as_slice(),
            [Action::Store(StoreRequest::CreateRepo { .. })]
        ),
        "`Enter` creates the repo: {emitted:?}"
    );

    bench.reply(&mut section, &StoreReply::Hierarchy(Some(Box::new(opened))));

    let emitted = bench.drained();
    assert_eq!(
        inferences(&emitted),
        vec![ids::WORKSPACE_GRAPHICS],
        "the applied `create_repo` is followed by one inference: {emitted:?}"
    );
}

/// A repo edited through `e`, with a root here, is followed by exactly one inference (D136).
#[tokio::test]
async fn an_edited_repo_on_a_workspace_with_a_root_is_followed_by_one_inference() {
    let backend = demo();
    let with_repos = with_root(tree_with_two_repos(&backend).await, "/srv/htui");
    let bench = SectionBench::new().await;
    let mut section = homed();
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(with_repos.clone()))),
    );
    let _ = bench.drained();

    for _ in 0..3 {
        bench.key(&mut section, "j");
    }
    bench.key(&mut section, "e");
    bench.key(&mut section, "enter");
    let emitted = bench.drained();
    assert!(
        matches!(
            emitted.as_slice(),
            [Action::Store(StoreRequest::UpdateRepo { .. })]
        ),
        "`Enter` updates the repo: {emitted:?}"
    );

    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(with_repos))),
    );

    let emitted = bench.drained();
    assert_eq!(
        inferences(&emitted),
        vec![ids::WORKSPACE_GRAPHICS],
        "the applied `update_repo` is followed by one inference: {emitted:?}"
    );
}

/// `p` changes no column inference reads, so it is never followed, root or not (P-8, D136).
#[tokio::test]
async fn p_is_not_followed_by_an_inference() {
    let backend = demo();
    let with_repos = with_root(tree_with_two_repos(&backend).await, "/srv/htui");
    let bench = SectionBench::new().await;
    let mut section = homed();
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(with_repos.clone()))),
    );
    let _ = bench.drained();

    for _ in 0..3 {
        bench.key(&mut section, "j");
    }
    bench.key(&mut section, "p");
    let _ = bench.drained();
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(with_repos))),
    );

    let emitted = bench.drained();
    assert!(
        inferences(&emitted).is_empty(),
        "`p` is not followed by an inference: {emitted:?}"
    );
}

/// An inference reply is a tree plus a notice built from its report (D117). Rendered from a
/// synthetic reply with fixed paths, so the frame does not move with a tempdir (H-10, D138).
/// `core` is the project's first repo, so it is the primary (MOD-106) and the frame says so.
#[tokio::test]
async fn an_inference_reply_renders_the_tree_and_the_report() {
    let backend = demo();
    let core = create_repo(&backend, "core", Some(CORE_REMOTE)).await;
    let docs = create_repo(&backend, "docs", None).await;
    let mut tree = with_root(
        demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await,
        "/srv/graphics",
    );
    for entry in &mut tree.projects[0].repos {
        if entry.repo.id == core {
            entry.local_path = Some(RepoBoxPath {
                repo_id: core,
                box_id: ids::BOX,
                local_path: "/srv/graphics/core".to_owned(),
                updated_at: entry.repo.updated_at,
            });
        }
    }
    let report = InferReport {
        root: Some("/srv/graphics".to_owned()),
        truncated: false,
        repos: vec![
            RepoInference {
                repo: core,
                name: "core".to_owned(),
                outcome: InferOutcome::Inferred {
                    path: "/srv/graphics/core".to_owned(),
                    by: MatchedBy::Remote,
                },
            },
            RepoInference {
                repo: docs,
                name: "docs".to_owned(),
                outcome: InferOutcome::NoMatch,
            },
        ],
    };

    let bench = SectionBench::new().await;
    let mut section = homed();
    bench.reply(
        &mut section,
        &StoreReply::RepoPathsInferred {
            tree: Box::new(tree),
            report,
        },
    );

    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(
            "inferred 1 of 2 \u{b7} no checkout: docs \u{2014} b on a repo sets it by hand"
        ),
        "the notice reports what was and was not inferred: {frame}"
    );
    insta::assert_snapshot!("inferred", frame);
}

/// The report is never prefixed by a refusal shown while the walk ran (R-57): once the reply lands
/// nothing is in flight. The follow-up is an edited repo's since MOD-116 M3 D17 (the root's write
/// left with the workspace row's verbs), and an editor's write leaves no notice to carry.
#[tokio::test]
async fn an_inference_report_drops_a_refusal_shown_during_the_walk() {
    let bench = SectionBench::new().await;
    let mut section = HierarchySection::new().with_home(None);
    let backend = demo();
    let rooted = with_root(tree_with_two_repos(&backend).await, "/srv/htui");
    let report = || InferReport {
        root: Some("/srv/htui".to_owned()),
        truncated: false,
        repos: vec![],
    };
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(rooted.clone()))),
    );
    let _ = bench.drained();

    // The follow-up: `alpha` edited and saved as it is.
    bench.key(&mut section, "j");
    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    bench.key(&mut section, "enter");
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(rooted.clone()))),
    );
    assert_eq!(inferences(&bench.drained()), vec![ids::WORKSPACE_GRAPHICS]);
    bench.key(&mut section, "e");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still inferring the repo paths \u{2014} wait for the store's answer"),
        "`e` is refused during the walk: {frame}"
    );
    assert!(
        !frame.contains("infer_repo_paths"),
        "no request name: {frame}"
    );
    bench.reply(
        &mut section,
        &StoreReply::RepoPathsInferred {
            tree: Box::new(rooted.clone()),
            report: report(),
        },
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("no repo in this workspace to infer"),
        "the report is shown: {frame}"
    );
    assert!(
        !frame.contains("wait for the store") && !frame.contains("stored as"),
        "nothing is in flight, and nothing is in front of it: {frame}"
    );

    // `i` carries no cause, and the refusal it provoked is not one.
    bench.key(&mut section, "i");
    let _ = bench.drained();
    bench.key(&mut section, "b");
    bench.reply(
        &mut section,
        &StoreReply::RepoPathsInferred {
            tree: Box::new(rooted),
            report: report(),
        },
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("no repo in this workspace to infer"),
        "the report is shown: {frame}"
    );
    assert!(
        !frame.contains("wait for the store") && !frame.contains("stored as"),
        "and nothing in front of it: {frame}"
    );
}

/// One report line for the notice cases.
fn line(name: &str, outcome: InferOutcome) -> RepoInference {
    RepoInference {
        repo: RepoId::new(),
        name: name.to_owned(),
        outcome,
    }
}

/// The notice grammar of D137, byte-exact, for every row of blueprint §6.5: no root, a truncated
/// scan, an empty workspace, and the counted sentence with each name list capped at three.
#[tokio::test]
async fn the_report_notice_names_what_was_not_inferred() {
    let inferred = || InferOutcome::Inferred {
        path: "/srv/graphics/core".to_owned(),
        by: MatchedBy::Remote,
    };
    let cases = [
        (
            InferReport {
                root: None,
                truncated: false,
                repos: vec![],
            },
            "no root on this box for this workspace \u{2014} e on the Workspaces tab sets its \
             folder, then i here"
                .to_owned(),
        ),
        (
            InferReport {
                root: Some("/srv/graphics".to_owned()),
                truncated: true,
                repos: vec![line("core", InferOutcome::ScanTruncated)],
            },
            format!("the scan stopped at {MAX_DIRS} directories; nothing inferred"),
        ),
        (
            InferReport {
                root: Some("/srv/graphics".to_owned()),
                truncated: false,
                repos: vec![],
            },
            "no repo in this workspace to infer".to_owned(),
        ),
        (
            InferReport {
                root: Some("/srv/graphics".to_owned()),
                truncated: false,
                repos: vec![
                    line("core", inferred()),
                    line("api", InferOutcome::AlreadySet),
                    line("docs", InferOutcome::NoMatch),
                    line("web", InferOutcome::Ambiguous { candidates: 2 }),
                ],
            },
            "inferred 1 of 3 \u{b7} 1 already set \u{b7} no checkout: docs \u{b7} ambiguous: web (2) \u{2014} b on a repo sets it by hand"
                .to_owned(),
        ),
        (
            InferReport {
                root: Some("/srv/graphics".to_owned()),
                truncated: false,
                repos: vec![
                    line("core", inferred()),
                    line("a1", InferOutcome::NoMatch),
                    line("a2", InferOutcome::NoMatch),
                    line("a3", InferOutcome::NoMatch),
                    line("a4", InferOutcome::NoMatch),
                    line("a5", InferOutcome::NoMatch),
                    line("gfx", InferOutcome::Refused("refused".to_owned())),
                ],
            },
            "inferred 1 of 7 \u{b7} no checkout: a1, a2, a3 +2 more \u{b7} refused: gfx \u{2014} b on a repo sets it by hand"
                .to_owned(),
        ),
        (
            InferReport {
                root: Some("/srv/graphics".to_owned()),
                truncated: false,
                repos: vec![line("core", inferred()), line("docs", inferred())],
            },
            "inferred 2 of 2".to_owned(),
        ),
    ];

    let backend = demo();
    let tree = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    for (report, expected) in cases {
        let bench = SectionBench::new().await;
        let mut section = homed();
        bench.reply(
            &mut section,
            &StoreReply::RepoPathsInferred {
                tree: Box::new(tree.clone()),
                report: report.clone(),
            },
        );
        let frame = bench.render_section(&section, 250);
        // The section's last row: the notice alone, the keys being the shell's (MOD-67 M6 T2).
        let notice = frame.lines().nth(29).unwrap_or_default().trim_end();
        assert_eq!(notice, expected, "{report:?} reads `{expected}`: {frame}");
    }
}

/// R1b B9: the "no root" notice follows the keys in force: the Workspaces tab's `edit` and this
/// section's `infer`, rebound, are named as rebound; `infer` unbound drops the step it would take.
#[tokio::test]
async fn the_no_root_notice_follows_the_keys_in_force() {
    let rootless = InferReport {
        root: None,
        truncated: false,
        repos: vec![],
    };
    let backend = demo();
    let tree = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    for (file, expected) in [
        (
            "[workspaces]\nedit = \"E\"\n[settings.hierarchy]\ninfer = \"I\"\n",
            "no root on this box for this workspace \u{2014} E on the Workspaces tab sets its \
             folder, then I here",
        ),
        (
            "[settings.hierarchy]\ninfer = []\n",
            "no root on this box for this workspace \u{2014} e on the Workspaces tab sets its folder",
        ),
    ] {
        let bench = SectionBench::new().await.with_keys(keys_from(file));
        let mut section = homed();
        bench.reply(
            &mut section,
            &StoreReply::RepoPathsInferred {
                tree: Box::new(tree.clone()),
                report: rootless.clone(),
            },
        );
        let frame = bench.render_section(&section, 250);
        let notice = frame.lines().nth(29).unwrap_or_default().trim_end();
        assert_eq!(notice, expected, "{file}: {frame}");
    }
}

// ---- section: path picker (MOD-49 T4; plan P1, P7, P8, P11; blueprint D7-D22) ----

/// A synthetic `DirListing` reply for `path`: `(name, is_link)` per entry, then `more`. The section
/// never stats a path, so a bench needs no filesystem (blueprint D18).
fn dirs(path: &str, names: &[(&str, bool)], more: usize) -> StoreReply {
    StoreReply::DirListing(DirListing {
        path: path.to_owned(),
        entries: names
            .iter()
            .map(|(name, is_link)| DirEntry {
                name: (*name).to_owned(),
                is_link: *is_link,
            })
            .collect(),
        more,
    })
}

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

/// The `ListDir` requests among `actions`, as `(path, show_hidden)`.
fn listings(actions: &[Action]) -> Vec<(String, bool)> {
    actions
        .iter()
        .filter_map(|action| match action {
            Action::Store(StoreRequest::ListDir { path, show_hidden }) => {
                Some((path.clone(), *show_hidden))
            }
            _ => None,
        })
        .collect()
}

/// Whether `actions` hold a path write: a repo's, the one `b` writes since MOD-116 M3 D17.
fn writes_a_path(actions: &[Action]) -> bool {
    actions
        .iter()
        .any(|action| matches!(action, Action::Store(StoreRequest::SetRepoPath { .. })))
}

/// Moves the cursor onto `alpha`, the first repo of [`tree_with_two_repos`]: workspace, project,
/// `alpha`. The picker opens on a repo row alone since MOD-116 M3 D17.
fn onto_alpha(bench: &SectionBench, section: &mut HierarchySection) {
    bench.key(section, "j");
    bench.key(section, "j");
}

/// A bench section over `tree`, `$HOME` fixed at `home`, with what the reply emitted drained.
fn picker_section(
    bench: &SectionBench,
    tree: HierarchySnapshot,
    home: Option<&str>,
) -> HierarchySection {
    let mut section = HierarchySection::new().with_home(home);
    bench.reply(&mut section, &StoreReply::Hierarchy(Some(Box::new(tree))));
    let _ = bench.drained();
    section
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

// -------------------------------------------------------------------------------------------
// MOD-67 M3 (lane L-C): Browse dispatches through `views::HIERARCHY_BROWSE`, so a chord matches
// with its modifiers, and every mode resolves through its own stack.
// -------------------------------------------------------------------------------------------

/// A bench section over the demo tree, with what the reply emitted drained.
async fn bench_over_demo(bench: &SectionBench) -> HierarchySection {
    let mut section = homed();
    let opened = demo_tree(&demo(), ids::WORKSPACE_GRAPHICS).await;
    bench.reply(&mut section, &StoreReply::Hierarchy(Some(Box::new(opened))));
    let _ = bench.drained();
    section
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

// -------------------------------------------------------------------------------------------
// MOD-67 M6 (lane L-B): the directory picker dispatches through `views::HIERARCHY_PICKER`, and
// the section's key-naming sentences name the keys in force.
// -------------------------------------------------------------------------------------------

/// Keys loaded from a key file holding `body` after its version line.
fn keys_from(body: &str) -> htui::keys::Keys {
    htui::keys::load_str(&format!("version = 1\n{body}")).expect("the key file loads")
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

/// A frame line with the kit's one-cell gutter (`▌` on the focused row, blank elsewhere) taken
/// off the front.
fn past_gutter(line: &str) -> &str {
    let mut chars = line.chars();
    chars.next();
    chars.as_str()
}

/// The index of the editor row labelled `label` (MOD-115 M3: a `kit::form` row reads
/// `[gutter][label column][two blanks][value]`), or `None` when no row carries it.
fn field_line(frame: &str, label: &str) -> Option<usize> {
    frame.lines().position(|line| {
        past_gutter(line)
            .strip_prefix(label)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with("  "))
    })
}

/// What the editor row labelled `label` shows, trimmed; `""` for a blank field.
fn field_value(frame: &str, label: &str) -> Option<String> {
    let line = frame.lines().nth(field_line(frame, label)?)?;
    Some(past_gutter(line)[label.len()..].trim().to_owned())
}

/// The frame's words joined by single spaces, so a wrapped sentence reads as one.
fn flat(frame: &str) -> String {
    frame.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One section drawn into a `width`x`height` buffer.
fn drawn_at(
    bench: &SectionBench,
    section: &dyn SettingsSection,
    width: u16,
    height: u16,
) -> Buffer {
    let area = Rect::new(0, 0, width, height);
    let mut terminal = Terminal::with_options(
        TestBackend::new(width, height),
        TerminalOptions {
            viewport: Viewport::Fixed(area),
        },
    )
    .expect("a test terminal");
    let ctx = bench.ctx();
    terminal
        .draw(|frame| section.render(frame, frame.area(), &ctx))
        .expect("the section draws");
    terminal.backend().buffer().clone()
}

/// The text of row `y` of `buffer`.
fn row_text(buffer: &Buffer, y: u16) -> String {
    (0..buffer.area.width)
        .map(|x| buffer[(x, y)].symbol())
        .collect()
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

/// A bench section over the demo tree holding one repo `core` with `remote` (and the project's
/// `integrate` set to `default` when given), the cursor on the repo row and its editor open,
/// focused on the `integrate` row (MOD-133 M2 E8).
async fn integrate_row(
    bench: &SectionBench,
    remote: Option<&str>,
    default: Option<IntegrateMode>,
) -> HierarchySection {
    let backend = demo();
    create_repo(&backend, "core", remote).await;
    let mut opened = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    if let Some(mode) = default {
        opened.projects[0]
            .project
            .settings
            .as_object_mut()
            .expect("the demo project's settings are an object")
            .insert(
                IntegrateMode::PROJECT_SETTING.to_owned(),
                mode.as_str().into(),
            );
    }
    let mut section = homed();
    bench.reply(&mut section, &StoreReply::Hierarchy(Some(Box::new(opened))));
    let _ = bench.drained();
    bench.key(&mut section, "j");
    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    for _ in 0..3 {
        assert_eq!(bench.key(&mut section, "down"), Handled::Consumed);
    }
    section
}

/// The `UpdateRepo` patch one press emitted, or a panic naming what was emitted instead.
#[track_caller]
fn repo_patch(emitted: &[Action]) -> RepoPatch {
    match emitted {
        [Action::Store(StoreRequest::UpdateRepo { patch, .. })] => patch.clone(),
        other => panic!("one `UpdateRepo`: {other:?}"),
    }
}

/// MOD-133 M2 E8: the repo editor's fourth row is `integrate`, a choice that reads
/// `default (<project default>)` until one is picked, cycles `default → local → push →
/// pull_request → default` with the choice keys (either way), and is what `Enter` sends.
#[tokio::test]
async fn the_repo_editor_cycles_integrate_and_sends_it() {
    let bench = SectionBench::new().await;
    let mut section = integrate_row(&bench, Some(CORE_REMOTE), None).await;

    let frame = bench.render_section(&section, 100);
    let rows: Vec<usize> = ["name", "remote url", "default branch", "integrate"]
        .into_iter()
        .map(|label| field_line(&frame, label).unwrap_or_else(|| panic!("`{label}`: {frame}")))
        .collect();
    assert!(
        rows.windows(2).all(|pair| pair[0] + 1 == pair[1]),
        "the choice is the fourth row: {rows:?} {frame}"
    );
    assert_eq!(
        field_value(&frame, "integrate").as_deref(),
        Some("\u{2039} default (local) \u{203a}"),
        "{frame}"
    );

    for (key, word) in [
        ("right", "local"),
        ("right", "push"),
        ("right", "pull_request"),
        ("right", "default (local)"),
        ("left", "pull_request"),
        ("left", "push"),
    ] {
        assert_eq!(bench.key(&mut section, key), Handled::Consumed);
        let frame = bench.render_section(&section, 100);
        assert_eq!(
            field_value(&frame, "integrate"),
            Some(format!("\u{2039} {word} \u{203a}")),
            "after `{key}`: {frame}"
        );
    }
    assert!(bench.drained().is_empty(), "a choice is not a write");

    // Down wraps from the choice row to the first field.
    bench.key(&mut section, "down");
    type_at(&bench, &mut section, "x");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_value(&frame, "name").as_deref(),
        Some("corex"),
        "{frame}"
    );
    bench.key(&mut section, "up");

    bench.key(&mut section, "enter");
    let patch = repo_patch(&bench.drained());
    assert_eq!(patch.integrate, Some(Some(IntegrateMode::Push)));
    assert_eq!(patch.name.as_deref(), Some("corex"));
}

/// MOD-133 M2 E8: `default` sends `Some(None)`, the column cleared back to the project's default.
#[tokio::test]
async fn the_default_choice_sends_a_cleared_mode() {
    let bench = SectionBench::new().await;
    let mut section = integrate_row(&bench, Some(CORE_REMOTE), None).await;
    bench.key(&mut section, "enter");
    assert_eq!(repo_patch(&bench.drained()).integrate, Some(None));
}

/// MOD-133 M2 E8: `pull_request` shows its refusal as the row's error and `Enter` refuses with it
/// in the notice, writing nothing.
#[tokio::test]
async fn pull_request_is_refused_on_the_repo_editor() {
    let bench = SectionBench::new().await;
    let mut section = integrate_row(&bench, Some(CORE_REMOTE), None).await;
    bench.key(&mut section, "left");
    let sentence = IntegrateMode::PullRequest
        .selectable_refusal(true)
        .expect("pull_request is refused");
    let frame = bench.render_section(&section, 100);
    assert!(flat(&frame).contains(&sentence), "the row's error: {frame}");
    assert!(
        error_text(&bench, &section, 100)
            .iter()
            .any(|line| line.contains("forge adapter")),
        "in the error colour"
    );

    bench.key(&mut section, "enter");
    assert!(bench.drained().is_empty(), "nothing is written");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        flat(&frame).matches(sentence.as_str()).count(),
        2,
        "the row's error and the notice: {frame}"
    );
}

/// MOD-133 M2 E8: `push` with an empty remote URL is refused as `pull_request` is; typing a URL
/// lifts the refusal and the same `Enter` sends both.
#[tokio::test]
async fn push_needs_the_remote_url_field() {
    let bench = SectionBench::new().await;
    let mut section = integrate_row(&bench, None, None).await;
    bench.key(&mut section, "right");
    bench.key(&mut section, "right");
    let sentence = IntegrateMode::Push
        .selectable_refusal(false)
        .expect("push without a remote is refused");
    let frame = bench.render_section(&section, 100);
    assert!(flat(&frame).contains(&sentence), "{frame}");
    bench.key(&mut section, "enter");
    assert!(bench.drained().is_empty(), "nothing is written");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        flat(&frame).matches(sentence.as_str()).count(),
        2,
        "the row's error and the notice: {frame}"
    );

    // Up to the remote URL (the choice row, then the branch, then the URL).
    bench.key(&mut section, "up");
    bench.key(&mut section, "up");
    type_at(&bench, &mut section, CORE_REMOTE);
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        flat(&frame).matches(sentence.as_str()).count(),
        1,
        "a URL lifts the row's error; the notice is the last press's: {frame}"
    );
    bench.key(&mut section, "enter");
    let patch = repo_patch(&bench.drained());
    assert_eq!(patch.integrate, Some(Some(IntegrateMode::Push)));
    assert_eq!(patch.remote_url, Some(Some(CORE_REMOTE.to_owned())));
}

/// MOD-133 M2 E8: an inherited default that would refuse is the row's help only — runs refuse
/// at start (M1 D3) — and never blocks the submit.
#[tokio::test]
async fn an_inherited_default_that_would_refuse_is_help_only() {
    let bench = SectionBench::new().await;
    let mut section = integrate_row(&bench, None, Some(IntegrateMode::Push)).await;
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_value(&frame, "integrate").as_deref(),
        Some("\u{2039} default (push) \u{203a}"),
        "{frame}"
    );
    let sentence = IntegrateMode::Push
        .selectable_refusal(false)
        .expect("push without a remote is refused");
    assert!(
        flat(&frame).contains(&sentence),
        "the help says so: {frame}"
    );
    assert!(
        error_text(&bench, &section, 100)
            .iter()
            .all(|line| !line.contains("needs a remote URL")),
        "as help, not as an error"
    );
    bench.key(&mut section, "enter");
    assert_eq!(repo_patch(&bench.drained()).integrate, Some(None));
}

/// MOD-133 M2 E8: only an existing repo's editor has the row; a new repo is created with the
/// project's default.
#[tokio::test]
async fn the_new_repo_editor_has_no_integrate_row() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "n");
    let frame = bench.render_section(&section, 100);
    assert_eq!(field_line(&frame, "integrate"), None, "{frame}");
}

/// MOD-83: the repo editor's labels read as words, not as column names.
#[tokio::test]
async fn the_editor_labels_read_as_words() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "n");
    let frame = bench.render_section(&section, 100);
    let rows: Vec<usize> = ["name", "remote url", "default branch", "primary (y/n)"]
        .into_iter()
        .map(|label| field_line(&frame, label).unwrap_or_else(|| panic!("`{label}`: {frame}")))
        .collect();
    assert!(
        rows.windows(2).all(|pair| pair[0] + 1 == pair[1]),
        "one row per field, in editor order: {rows:?} {frame}"
    );
    assert_eq!(
        field_value(&frame, "default branch").as_deref(),
        Some("main")
    );
    for raw in ["remote_url", "default_branch"] {
        assert!(!frame.contains(raw), "`{raw}` is gone: {frame}");
    }

    // The name is required, and the refusal names the field as the form does.
    bench.key(&mut section, "enter");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("`name` is required"), "{frame}");
}

/// MOD-85: in the editor the accent marks the focused row's gutter and the tree's cursor, and
/// nothing else: no label is drawn in it.
#[tokio::test]
async fn the_editor_marks_its_focused_row_and_no_label_takes_the_accent() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "n");
    bench.key(&mut section, "tab");
    let frame = bench.render_section(&section, 100);
    let url = u16::try_from(field_line(&frame, "remote url").expect("a `remote url` row"))
        .expect("a row");
    let accent = bench
        .ctx()
        .accent()
        .fg
        .expect("the Settings accent has a colour");
    let buffer = drawn(&bench, &section, 100);
    let accented: Vec<(u16, u16)> = (0..buffer.area.height)
        .flat_map(|y| (0..buffer.area.width).map(move |x| (x, y)))
        .filter(|(x, y)| buffer[(*x, *y)].fg == accent)
        .collect();
    assert!(
        accented
            .iter()
            .all(|(x, y)| *x == 0 && buffer[(*x, *y)].symbol() == "\u{258c}"),
        "only gutters take the accent: {accented:?}"
    );
    assert!(
        accented.contains(&(0, url)),
        "the focused field is marked: {accented:?} {frame}"
    );
    assert_eq!(
        accented.len(),
        2,
        "that field and the tree's cursor: {accented:?}"
    );
}

/// The empty states say what is missing and what to do next (MOD-115 audit item 2, MOD-83).
#[tokio::test]
async fn the_empty_states_carry_a_next_step() {
    let bench = SectionBench::new().await;
    let mut section = homed();
    bench.reply(&mut section, &StoreReply::Hierarchy(None));
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("no workspace"), "{frame}");
    assert!(
        frame.contains("`N` on the Workspaces tab creates one"),
        "{frame}"
    );

    let unbound = SectionBench::new()
        .await
        .with_keys(keys_from("[workspaces]\nnew = []\n"));
    let frame = unbound.render_section(&section, 100);
    assert!(!frame.contains("creates one"), "{frame}");
    assert!(
        frame.contains("a workspace created elsewhere shows up here"),
        "{frame}"
    );

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "hierarchy",
            message: "connection refused".to_owned(),
        },
    );
    let flagged = error_text(&bench, &section, 100);
    assert!(
        flagged.contains(&"hierarchy needs Postgres".to_owned()),
        "the refusal is an error: {flagged:?}"
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("Settings \u{203a} Connection stores a DSN"),
        "{frame}"
    );
    assert!(
        frame.contains("r asks again once the store answers"),
        "{frame}"
    );
}

/// MOD-83: the counts of a delete read as words with their nouns, never `1 rows`.
#[tokio::test]
async fn a_delete_counts_in_words() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "d");
    let _ = bench.drained();
    bench.reply(
        &mut section,
        &StoreReply::DeleteReach(Some(Box::new(DeleteReach {
            items: 1,
            phases: 2,
            ..DeleteReach::default()
        }))),
    );
    let frame = flat(&bench.render_section(&section, 100));
    assert!(
        frame.contains("Gone for good: 1 item, 2 phases."),
        "{frame}"
    );

    bench.key(&mut section, "y");
    type_at(&bench, &mut section, "vulkan-tutorials");
    bench.key(&mut section, "enter");
    let _ = bench.drained();
    bench.reply(
        &mut section,
        &StoreReply::Deleted {
            target: DeleteTarget::Project(ids::PROJECT_VULKAN),
            reach: Box::new(DeleteReach {
                items: 1,
                ..DeleteReach::default()
            }),
            mirror: MirrorAfterDelete::Rebuilt,
        },
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("deleted `vulkan-tutorials`: 1 row across 1 table; mirror rebuilt"),
        "{frame}"
    );
}

/// MOD-147 A1: a workspace delete takes its scope row and everything the row owns, and the
/// warning names those counts as a project delete's does, after the links and box paths; with
/// nothing beyond those two, it adds nothing. The warning is the Workspaces tab's since MOD-116 M3
/// D10 (the same headline, [`workspace_delete_warning`]), so it is read here directly.
#[test]
fn a_workspace_delete_names_what_its_scope_row_takes() {
    let warning = workspace_delete_warning(
        "graphics",
        &DeleteReach {
            workspace_links: 1,
            items: 1,
            item_kinds: 1,
            step_graphs: 1,
            phases: 2,
            prompt_templates: 10,
            documents: 1,
            ..DeleteReach::default()
        },
    );
    assert_eq!(
        warning,
        "This deletes workspace `graphics`: 1 project link and 0 box root paths. Its projects \
         survive and stay reachable from other workspaces. Gone for good with it: 1 item, 1 kind, \
         1 graph, 2 phases, 10 templates, 1 document."
    );

    let warning = workspace_delete_warning(
        "graphics",
        &DeleteReach {
            workspace_links: 1,
            workspace_box_paths: 1,
            ..DeleteReach::default()
        },
    );
    assert!(
        warning.contains("1 project link and 1 box root path"),
        "{warning}"
    );
    assert!(!warning.contains("Gone for good"), "{warning}");
}

/// MOD-83: a write in flight reads in words, on the Browse hint as in the refusal, and never as a
/// store request name.
#[tokio::test]
async fn a_write_in_flight_reads_in_words() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    bench.key(&mut section, "i");
    let _ = bench.drained();
    let hint = bench.key_hint(&section);
    assert!(
        hint.ends_with(" \u{b7} inferring the repo paths\u{2026}"),
        "{hint}"
    );
    for name in REQUEST_NAMES {
        assert!(!hint.contains(name), "`{name}` on the hint: {hint}");
    }
}

/// MOD-83: the primary repo says so in a word, not with a bare `*`.
#[tokio::test]
async fn the_primary_repo_reads_as_a_word() {
    let bench = SectionBench::new().await;
    let tree = tree_with_two_repos(&demo()).await;
    let section = picker_section(&bench, tree, None);
    let frame = bench.render_section(&section, 100);
    let row = |name: &str| -> String {
        frame
            .lines()
            .find(|line| line.contains(&format!(" {name} ")))
            .unwrap_or_else(|| panic!("the {name} row: {frame}"))
            .trim()
            .to_owned()
    };
    assert!(
        row("alpha").starts_with("alpha \u{b7} primary  main"),
        "{}",
        row("alpha")
    );
    assert!(!row("beta").contains("primary"), "{}", row("beta"));
    assert!(!frame.contains('*'), "{frame}");
}

/// The section reports its scroll for the Settings pane's scrollbar (MOD-115 M3 D-11): the tree's
/// rows beside the rect they were drawn into (RV2, RV1 M2's span), the rows under it not padded
/// in, and the first one drawn, the cursor kept on screen.
#[tokio::test]
async fn the_section_reports_its_scroll_for_the_pane() {
    let bench = SectionBench::new().await;
    let tree = tree_with_two_repos(&demo()).await;
    let mut section = picker_section(&bench, tree, None);
    assert_eq!(
        section.scroll().map(|span| (span.total, span.offset)),
        None,
        "nothing is drawn yet"
    );

    // Four tree rows (workspace, project, two repos) over three, the notice line under them.
    let _ = drawn_at(&bench, &section, 100, 4);
    assert_eq!(
        section.scroll().map(|span| (span.total, span.offset)),
        Some((4, 0))
    );
    let tree = section
        .scroll()
        .and_then(|span| span.rows)
        .expect("the tree's rows");
    assert_eq!(
        (tree.y, tree.height),
        (0, 3),
        "above the notice line: {tree:?}"
    );

    for _ in 0..3 {
        bench.key(&mut section, "j");
    }
    let buffer = drawn_at(&bench, &section, 100, 4);
    assert_eq!(
        section.scroll().map(|span| (span.total, span.offset)),
        Some((4, 1))
    );
    let last = row_text(&buffer, 2);
    assert!(
        last.starts_with('\u{258c}') && last.contains("beta"),
        "the cursor is on screen: {last}"
    );
}

/// The picker is a kit modal (MOD-115 M3): rounded, titled, its cursor the list's gutter and
/// band (MOD-85: not the accent alone), its path header in the title role.
#[tokio::test]
async fn the_picker_is_a_kit_modal_over_a_kit_list() {
    let bench = SectionBench::new().await;
    let rooted = with_root(tree_with_two_repos(&demo()).await, "/srv");
    let mut section = picker_section(&bench, rooted, None);
    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "b");
    bench.reply(
        &mut section,
        &dirs("/srv", &[("htui", false), ("notes", false)], 0),
    );
    bench.key(&mut section, "j");

    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("\u{256d} Checkout of `alpha` on this box \u{2500}"),
        "{frame}"
    );
    assert!(frame.contains("\u{258c}notes/"), "{frame}");
    assert!(!frame.contains("> "), "no `>` cursor: {frame}");

    let theme = Theme::default();
    let buffer = drawn(&bench, &section, 100);
    // The modal's content starts on row 2 of the 30: the tree's own `/srv` is on row 0, under it.
    let at = |needle: &str| -> (u16, u16) {
        (2..buffer.area.height)
            .find_map(|y| {
                let text = row_text(&buffer, y);
                text.find(needle).map(|byte| {
                    let x = text[..byte].chars().count();
                    (u16::try_from(x).expect("a column"), y)
                })
            })
            .unwrap_or_else(|| panic!("`{needle}` is drawn"))
    };
    let (x, y) = at("notes/");
    assert_eq!(buffer[(x, y)].bg, theme.selected.bg.unwrap_or(Color::Reset));
    assert_eq!(
        buffer[(x - 1, y)].fg,
        theme.accent.fg.unwrap_or(Color::Reset),
        "the modal's own accent marks the gutter"
    );
    let (x, y) = at("/srv");
    assert_eq!(y, 2, "the header is the modal's first row");
    assert!(
        buffer[(x, y)]
            .modifier
            .contains(ratatui::style::Modifier::BOLD),
        "the header is in the title role"
    );
    assert_ne!(buffer[(x, y)].fg, theme.accent.fg.unwrap_or(Color::Reset));
    let (x, y) = at("htui/");
    assert_ne!(buffer[(x, y)].fg, theme.accent.fg.unwrap_or(Color::Reset));

    // The go-to field is a one-row form: the marker, its label, the field.
    bench.key(&mut section, "/");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.lines().any(|line| line.contains("\u{258c}go to")
            && line
                .trim_end()
                .trim_end_matches('\u{2502}')
                .trim_end()
                .ends_with('/')),
        "{frame}"
    );
}

/// MOD-81: the section at 80 columns, through the shell.
#[tokio::test]
async fn the_section_at_80_columns() {
    let store = MemStore::demo();
    let _ = tree_with_two_repos(&Backend::memory(store.clone())).await;
    let mut harness = hierarchy_over(store).await.size(80, 24);
    harness.settle().await;
    let frame = harness.render();
    assert!(frame.contains("alpha \u{b7} primary"), "{frame}");
    insta::assert_snapshot!("demo_80", frame);
}

// ---- MOD-147 M3 T2: the scope row in the tree, the folder line (D11, D12) ----

/// MOD-147 M3 D11: the tree carries the workspace's scope row beside its projects, for the
/// Secrets section's workspace row, and still never lists it as a project.
#[tokio::test]
async fn the_tree_carries_the_scope_row() {
    let tree = tree(serve(&demo(), &StoreRequest::Hierarchy(ids::WORKSPACE_GRAPHICS)).await);
    let scope_row = tree.scope_row.as_ref().expect("Graphics has a scope row");
    assert_eq!(scope_row.id, ids::PROJECT_SCOPE_GRAPHICS);
    assert_eq!(scope_row.slug, "@graphics");
    assert_eq!(scope_row.owner_workspace_id, Some(ids::WORKSPACE_GRAPHICS));
    assert!(
        tree.projects
            .iter()
            .all(|entry| entry.project.id != ids::PROJECT_SCOPE_GRAPHICS),
        "the scope row is not a project of the tree"
    );
}

/// The section over `tree`, with `$HOME` fixed at `home`.
fn folder_section(
    bench: &SectionBench,
    tree: &HierarchySnapshot,
    home: Option<&str>,
) -> HierarchySection {
    let mut section = HierarchySection::new().with_home(home);
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(tree.clone()))),
    );
    let _ = bench.drained();
    section
}

/// The workspace row's text: the first drawn line naming the workspace.
fn workspace_line(frame: &str) -> String {
    frame
        .lines()
        .find(|line| line.contains("Graphics (graphics)"))
        .map(|line| {
            line.trim_matches(|c: char| c == '\u{2502}' || c.is_whitespace())
                .to_owned()
        })
        .unwrap_or_else(|| panic!("no workspace row in {frame}"))
}

/// MOD-147 M3 D12: with no row for this box the workspace row shows the default folder under
/// `$HOME`, written `~/…`, and says it is the default.
#[tokio::test]
async fn the_workspace_row_shows_the_default_folder_on_this_box() {
    let bench = SectionBench::new().await;
    let opened = demo_tree(&demo(), ids::WORKSPACE_GRAPHICS).await;
    let section = folder_section(&bench, &opened, Some("/home/u"));

    let line = workspace_line(&bench.render_section(&section, 100));
    assert!(
        line.ends_with(
            "Graphics (graphics) \u{2014} folder on this box: ~/workspaces/graphics (default)"
        ),
        "{line}"
    );
}

/// A stored root is the folder, without `(default)`; one under `$HOME` is written `~/…`.
#[tokio::test]
async fn a_stored_root_drops_the_default_mark() {
    let bench = SectionBench::new().await;
    let opened = demo_tree(&demo(), ids::WORKSPACE_GRAPHICS).await;

    let section = folder_section(
        &bench,
        &with_root(opened.clone(), "/srv/graphics"),
        Some("/home/u"),
    );
    let line = workspace_line(&bench.render_section(&section, 100));
    assert!(
        line.ends_with("folder on this box: /srv/graphics"),
        "{line}"
    );

    let section = folder_section(&bench, &with_root(opened, "/home/u/art"), Some("/home/u"));
    let line = workspace_line(&bench.render_section(&section, 100));
    assert!(line.ends_with("folder on this box: ~/art"), "{line}");
}

/// Without `$HOME` and without a row there is no folder to name: `unset`; a row still is one.
#[tokio::test]
async fn no_home_and_no_row_is_unset() {
    let bench = SectionBench::new().await;
    let opened = demo_tree(&demo(), ids::WORKSPACE_GRAPHICS).await;

    let section = folder_section(&bench, &opened, None);
    let line = workspace_line(&bench.render_section(&section, 100));
    assert!(line.ends_with("folder on this box: unset"), "{line}");

    let section = folder_section(&bench, &with_root(opened, "/srv/graphics"), None);
    let line = workspace_line(&bench.render_section(&section, 100));
    assert!(
        line.ends_with("folder on this box: /srv/graphics"),
        "{line}"
    );
}

/// A slug that is not one plain name has no default folder (MOD-147 M1 R1): `unset`.
#[tokio::test]
async fn a_slug_that_is_not_one_name_is_unset() {
    let bench = SectionBench::new().await;
    let mut opened = demo_tree(&demo(), ids::WORKSPACE_GRAPHICS).await;
    opened.workspace.slug = "art/graphics".to_owned();
    let section = folder_section(&bench, &opened, Some("/home/u"));

    let frame = bench.render_section(&section, 100);
    let line = frame
        .lines()
        .find(|line| line.contains("Graphics (art/graphics)"))
        .unwrap_or_else(|| panic!("no workspace row in {frame}"));
    assert!(line.contains("folder on this box: unset"), "{line}");
    assert!(!line.contains("(default)"), "{line}");
}

// ---- MOD-116 M3 T5: the workspace row is read only here (D17) ----

/// MOD-116 M3 D17: `e`, `b` and `d` on the workspace row name the Workspaces tab's keys, and ask
/// and open nothing; `N` is no key of this section any more. The words follow the tab's keys in
/// force: rebound, the new chord; unbound, where to go.
#[tokio::test]
async fn e_b_and_d_on_the_workspace_row_name_the_workspaces_tab() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    for (key, said) in [
        ("e", "`e` on the Workspaces tab edits the workspace"),
        ("b", "`e` on the Workspaces tab sets its folder"),
        ("d", "`d` on the Workspaces tab deletes it"),
    ] {
        assert_eq!(bench.key(&mut section, key), Handled::Consumed, "`{key}`");
        assert!(bench.drained().is_empty(), "`{key}` asks nothing");
        assert!(!section.captures_input(), "`{key}` opens nothing");
        let frame = bench.render_section(&section, 100);
        assert!(frame.contains(said), "`{key}`: {frame}");
    }
    assert_eq!(
        bench.key(&mut section, "N"),
        Handled::Pass,
        "`N` is not bound here"
    );
    assert!(!section.captures_input(), "`N` opens nothing");
    assert!(bench.drained().is_empty(), "`N` asks nothing");
    assert!(
        !bench.key_hint(&section).contains("workspace"),
        "the hint offers no workspace verb: {}",
        bench.key_hint(&section)
    );

    let bench = SectionBench::new()
        .await
        .with_keys(keys_from("[workspaces]\nedit = \"E\"\ndelete = []\n"));
    let mut section = bench_over_demo(&bench).await;
    for (key, said) in [
        ("e", "`E` on the Workspaces tab edits the workspace"),
        ("b", "`E` on the Workspaces tab sets its folder"),
        ("d", "delete the workspace on the Workspaces tab"),
    ] {
        bench.key(&mut section, key);
        let frame = bench.render_section(&section, 100);
        assert!(frame.contains(said), "`{key}`: {frame}");
    }
}

/// MOD-116 M3 D17: `n` on the workspace row still opens the bare project editor, and `Enter` asks
/// for the project in the scope's workspace.
#[tokio::test]
async fn n_on_the_workspace_row_still_creates_a_project() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    bench.key(&mut section, "n");
    assert!(section.captures_input(), "the project editor is open");
    type_at(&bench, &mut section, "shaders");
    bench.key(&mut section, "tab");
    type_at(&bench, &mut section, "Shaders");
    bench.key(&mut section, "enter");

    let emitted = bench.drained();
    let [
        Action::Store(StoreRequest::CreateProject {
            workspace,
            slug,
            name,
            description,
        }),
    ] = emitted.as_slice()
    else {
        panic!("`Enter` is one `CreateProject`: {emitted:?}");
    };
    assert_eq!(*workspace, ids::WORKSPACE_GRAPHICS);
    assert_eq!((slug.as_str(), name.as_str()), ("shaders", "Shaders"));
    assert_eq!(description, "");
}

// ---- MOD-145 T8: the kind row, folder and archived rows, the archive pane (P21) ----

/// A fixed archive stamp, so a frame never carries the day it ran.
fn archived_on() -> chrono::DateTime<Utc> {
    chrono::DateTime::parse_from_rfc3339("2026-11-01T09:30:00Z")
        .expect("a timestamp")
        .with_timezone(&Utc)
}

/// `vulkan-tutorials` with `alpha` (primary) and `beta` as [`tree_with_two_repos`] builds them,
/// the folder `docs` and the git repo `old`, archived (its stamp fixed at [`archived_on`]).
async fn tree_with_a_folder_and_an_archived_repo(backend: &Backend) -> HierarchySnapshot {
    let _ = tree_with_two_repos(backend).await;
    create_repo_of(backend, "docs", Vcs::Folder).await;
    let old = create_repo_of(backend, "old", Vcs::Git).await;
    let before = demo_tree(backend, ids::WORKSPACE_GRAPHICS).await;
    let token = before.projects[0]
        .repos
        .iter()
        .find(|entry| entry.repo.id == old)
        .expect("old is listed")
        .repo
        .updated_at;
    let mut after = tree(
        serve(
            backend,
            &StoreRequest::ArchiveRepo {
                project: ids::PROJECT_VULKAN,
                id: old,
                expected: token,
                successor: None,
            },
        )
        .await,
    );
    for entry in &mut after.projects[0].repos {
        if entry.repo.archived_at.is_some() {
            entry.repo.archived_at = Some(archived_on());
        }
    }
    after
}

/// The line of `frame` whose row names `name`, trimmed, or a panic naming the frame.
#[track_caller]
fn repo_line(frame: &str, name: &str) -> String {
    frame
        .lines()
        .map(past_gutter)
        .find(|line| line.trim_start().starts_with(&format!("{name} ")))
        .unwrap_or_else(|| panic!("the {name} row: {frame}"))
        .trim()
        .to_owned()
}

/// P21: the new-repo form gains a `kind` choice row after its fields, `git` by default, cycled by
/// the choice keys and named by the choice hint while the cursor is on it.
#[tokio::test]
async fn the_new_repo_form_has_a_kind_row() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "n");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_line(&frame, "kind"),
        field_line(&frame, "primary (y/n)").map(|line| line + 1),
        "the kind row follows the fields: {frame}"
    );
    assert_eq!(
        field_value(&frame, "kind").as_deref(),
        Some("\u{2039} git \u{203a}"),
        "{frame}"
    );
    for _ in 0..4 {
        assert_eq!(bench.key(&mut section, "down"), Handled::Consumed);
    }
    let hint = bench.key_hint(&section);
    assert!(
        hint.contains(" kind \u{b7} "),
        "the kind row's hint: {hint}"
    );
    assert!(!hint.contains(" mode "), "not `integrate`'s word: {hint}");
    for (key, word) in [("right", "folder"), ("right", "git"), ("left", "folder")] {
        assert_eq!(bench.key(&mut section, key), Handled::Consumed);
        let frame = bench.render_section(&section, 100);
        assert_eq!(
            field_value(&frame, "kind"),
            Some(format!("\u{2039} {word} \u{203a}")),
            "after `{key}`: {frame}"
        );
    }
    assert!(bench.drained().is_empty(), "a choice is not a write");
    insta::assert_snapshot!("editor_repo_folder", bench.render_section(&section, 100));
}

/// The `CreateRepo` one press emitted, or a panic naming what was emitted instead.
#[track_caller]
fn created_repo(emitted: &[Action]) -> (Option<String>, Option<String>, Vcs) {
    match emitted {
        [
            Action::Store(StoreRequest::CreateRepo {
                remote_url,
                default_branch,
                vcs,
                ..
            }),
        ] => (remote_url.clone(), default_branch.clone(), *vcs),
        other => panic!("one `CreateRepo`: {other:?}"),
    }
}

/// The new-repo form on `vulkan-tutorials`, `name` typed, focus on the `kind` row.
async fn new_repo_on_kind(bench: &SectionBench, name: &str) -> HierarchySection {
    let mut section = bench_over_demo(bench).await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "n");
    type_at(bench, &mut section, name);
    for _ in 0..4 {
        bench.key(&mut section, "down");
    }
    section
}

/// P21: a folder is created with no remote and no branch, whatever the branch field holds; a git
/// repo keeps its branch.
#[tokio::test]
async fn a_folder_is_sent_without_a_remote_or_a_branch() {
    let bench = SectionBench::new().await;
    let mut section = new_repo_on_kind(&bench, "notes").await;
    bench.key(&mut section, "right");
    bench.key(&mut section, "enter");
    assert_eq!(
        created_repo(&bench.drained()),
        (None, None, Vcs::Folder),
        "a folder carries no git field"
    );

    let mut section = new_repo_on_kind(&bench, "core").await;
    bench.key(&mut section, "enter");
    assert_eq!(
        created_repo(&bench.drained()),
        (None, Some("main".to_owned()), Vcs::Git)
    );
}

/// P21: a folder with a typed remote is refused by the form with the store's own sentence, and
/// nothing is sent.
#[tokio::test]
async fn a_folder_with_a_typed_remote_is_refused_by_the_form() {
    let bench = SectionBench::new().await;
    let mut section = new_repo_on_kind(&bench, "notes").await;
    bench.key(&mut section, "right");
    // Up to the `remote url` field: past `primary (y/n)`; a folder hides `default branch`.
    for _ in 0..2 {
        bench.key(&mut section, "up");
    }
    type_at(&bench, &mut section, "git@example.com:notes.git");
    bench.key(&mut section, "enter");
    assert!(bench.drained().is_empty(), "nothing is written");
    let frame = bench.render_section(&section, 100);
    assert!(
        flat(&frame).contains(&folder_has_no_git_fields("notes")),
        "the refusal is the notice: {frame}"
    );
}

/// P21: a folder row reads `<name>  folder  —  <path>` and an archived row
/// `<name>  archived <date>`, dimmed, after the live ones; the git rows keep `demo_80`'s bytes.
#[tokio::test]
async fn folder_and_archived_rows_render() {
    let bench = SectionBench::new().await;
    let tree = tree_with_a_folder_and_an_archived_repo(&demo()).await;
    let section = picker_section(&bench, tree, Some(HOME));
    let frame = bench.render_section(&section, 80);
    assert_eq!(
        repo_line(&frame, "alpha"),
        "alpha \u{b7} primary  main  \u{2014}  unset"
    );
    assert_eq!(repo_line(&frame, "beta"), "beta  main  \u{2014}  unset");
    assert_eq!(repo_line(&frame, "docs"), "docs  folder  \u{2014}  unset");
    assert_eq!(repo_line(&frame, "old"), "old  archived 2026-11-01");
    let demo_80 = include_str!("snapshots/it__hierarchy__demo_80.snap");
    for name in ["alpha", "beta"] {
        assert!(
            demo_80.contains(&format!("     {}  ", repo_line(&frame, name))),
            "the {name} row keeps demo_80's bytes"
        );
    }
    let buffer = drawn(&bench, &section, 80);
    let dim = Theme::default().dim.fg;
    let y = (0..buffer.area.height)
        .find(|y| row_text(&buffer, *y).contains("old  archived"))
        .expect("the archived row is drawn");
    let x = (0..buffer.area.width)
        .find(|x| buffer[(*x, y)].symbol() == "o")
        .expect("its name");
    assert_eq!(buffer[(x, y)].fg, dim.unwrap_or(Color::Reset), "dimmed");
    insta::assert_snapshot!("folder_and_archived_80", frame);
}

/// The `ArchiveRepo` one press emitted, or a panic naming what was emitted instead.
#[track_caller]
fn archived_request(emitted: &[Action]) -> (RepoId, Option<RepoId>) {
    match emitted {
        [Action::Store(StoreRequest::ArchiveRepo { id, successor, .. })] => (*id, *successor),
        other => panic!("one `ArchiveRepo`: {other:?}"),
    }
}

/// The id of `name` in `tree`'s first project.
#[track_caller]
fn repo_id(tree: &HierarchySnapshot, name: &str) -> RepoId {
    tree.projects[0]
        .repos
        .iter()
        .find(|entry| entry.repo.name == name)
        .unwrap_or_else(|| panic!("{name} is listed"))
        .repo
        .id
}

/// `alpha` (primary), `beta` and `gamma`, created in that order, as a bench section.
async fn three_repos(bench: &SectionBench) -> (HierarchySection, HierarchySnapshot) {
    let backend = demo();
    let _ = tree_with_two_repos(&backend).await;
    create_repo_of(&backend, "gamma", Vcs::Git).await;
    let tree = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    (picker_section(bench, tree.clone(), Some(HOME)), tree)
}

/// P21, MOD-106: `a` on the primary of several live repos opens the pane with the others as its
/// successor choice, oldest first; `j` moves it; `Enter` sends the chosen one.
#[tokio::test]
async fn a_on_the_primary_chooses_a_successor() {
    let bench = SectionBench::new().await;
    let (mut section, tree) = three_repos(&bench).await;
    onto_alpha(&bench, &mut section);
    assert_eq!(bench.key(&mut section, "a"), Handled::Consumed);
    assert!(
        bench.drained().is_empty(),
        "the pane opens; nothing is sent"
    );
    assert!(section.captures_input(), "the pane is a mode");
    insta::assert_snapshot!("archive_successor", bench.render_section(&section, 100));
    assert!(
        bench.key_hint(&section).contains("successor"),
        "{}",
        bench.key_hint(&section)
    );

    bench.key(&mut section, "j");
    let frame = bench.render_section(&section, 100);
    let chosen = frame
        .lines()
        .find(|line| line.contains('\u{25b8}'))
        .unwrap_or_else(|| panic!("a chosen successor: {frame}"));
    assert!(chosen.contains("gamma"), "{frame}");

    bench.key(&mut section, "enter");
    assert_eq!(
        archived_request(&bench.drained()),
        (repo_id(&tree, "alpha"), Some(repo_id(&tree, "gamma")))
    );
}

/// P21: `Esc` closes the pane and sends nothing.
#[tokio::test]
async fn esc_closes_the_archive_pane() {
    let bench = SectionBench::new().await;
    let (mut section, _) = three_repos(&bench).await;
    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "a");
    assert_eq!(bench.key(&mut section, "esc"), Handled::Consumed);
    assert!(bench.drained().is_empty(), "nothing is sent");
    assert!(!section.captures_input(), "back in Browse");
}

/// P21: `a` on a repo that is not the primary, or on the only repo, asks a plain confirm and
/// sends no successor.
#[tokio::test]
async fn a_on_a_non_primary_or_the_only_repo_is_a_plain_confirm() {
    let bench = SectionBench::new().await;
    let (mut section, tree) = three_repos(&bench).await;
    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "j");
    bench.key(&mut section, "a");
    let frame = bench.render_section(&section, 100);
    assert!(!frame.contains('\u{25b8}'), "no successor choice: {frame}");
    assert!(flat(&frame).contains("archive `beta`"), "{frame}");
    bench.key(&mut section, "enter");
    assert_eq!(
        archived_request(&bench.drained()),
        (repo_id(&tree, "beta"), None)
    );

    let backend = demo();
    create_repo_of(&backend, "solo", Vcs::Git).await;
    let tree = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    let mut section = picker_section(&bench, tree.clone(), Some(HOME));
    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "a");
    let frame = bench.render_section(&section, 100);
    assert!(
        !frame.contains('\u{25b8}'),
        "no successor to choose: {frame}"
    );
    insta::assert_snapshot!("archive_confirm", frame);
    bench.key(&mut section, "enter");
    assert_eq!(
        archived_request(&bench.drained()),
        (repo_id(&tree, "solo"), None)
    );
}

/// P21: `a`, `e`, `p` and `b` on an archived row say so and send nothing.
#[tokio::test]
async fn keys_on_an_archived_row_are_refused_with_a_notice() {
    let bench = SectionBench::new().await;
    let tree = tree_with_a_folder_and_an_archived_repo(&demo()).await;
    let mut section = picker_section(&bench, tree, Some(HOME));
    // workspace, project, alpha, beta, docs, old.
    for _ in 0..5 {
        bench.key(&mut section, "j");
    }
    for key in ["a", "e", "p", "b"] {
        assert_eq!(bench.key(&mut section, key), Handled::Consumed, "{key}");
        assert!(bench.drained().is_empty(), "`{key}` sends nothing");
        assert!(!section.captures_input(), "`{key}` opens nothing");
        let frame = bench.render_section(&section, 100);
        assert!(
            flat(&frame).contains("`old` is archived"),
            "`{key}`'s notice: {frame}"
        );
    }
}

/// P21: `a` on a project row names the row it wants and opens nothing.
#[tokio::test]
async fn a_on_a_project_row_wants_a_repo_row() {
    let bench = SectionBench::new().await;
    let (mut section, _) = three_repos(&bench).await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "a");
    assert!(bench.drained().is_empty());
    assert!(!section.captures_input());
    let frame = bench.render_section(&section, 100);
    assert!(flat(&frame).contains("`a` wants a repo row"), "{frame}");
}

/// P21: the tree that answers the archive closes the pane; a refusal closes it too.
#[tokio::test]
async fn the_archive_reply_closes_the_pane() {
    let bench = SectionBench::new().await;
    let (mut section, tree) = three_repos(&bench).await;
    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "a");
    bench.key(&mut section, "enter");
    let _ = bench.drained();
    assert!(section.captures_input(), "open until the reply");
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(tree.clone()))),
    );
    assert!(!section.captures_input(), "the tree closed it");

    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "a");
    bench.key(&mut section, "enter");
    let _ = bench.drained();
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "archive_repo",
            message: "in use".to_owned(),
        },
    );
    assert!(!section.captures_input(), "a refusal closed it");
}

/// P21: the browse hint names `archive` after `memory`, past the 100-column cut-off, so the
/// `demo` snapshot's hint row does not move.
#[tokio::test]
async fn the_browse_hint_names_archive_after_memory() {
    let bench = SectionBench::new().await;
    let section = bench_over_demo(&bench).await;
    let hint = bench.key_hint(&section);
    assert!(hint.contains("m memory \u{b7} a archive"), "{hint}");
}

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

/// `ArchiveRepo` of `id` in `project`, with no successor, through the worker.
async fn archive(backend: &Backend, project: ProjectId, id: RepoId) {
    let token = backend
        .writer()
        .expect("a memory backend writes")
        .repos_with_archived(project)
        .await
        .expect("the repos are read")
        .into_iter()
        .find(|repo| repo.id == id)
        .expect("the repo is listed")
        .updated_at;
    let _ = tree(
        serve(
            backend,
            &StoreRequest::ArchiveRepo {
                project,
                id,
                expected: token,
                successor: None,
            },
        )
        .await,
    );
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
