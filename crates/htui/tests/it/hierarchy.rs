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

// -------------------------------------------------------------------------------------------
// MOD-67 M6 (lane L-B): the directory picker dispatches through `views::HIERARCHY_PICKER`, and
// the section's key-naming sentences name the keys in force.
// -------------------------------------------------------------------------------------------

/// Keys loaded from a key file holding `body` after its version line.
fn keys_from(body: &str) -> htui::keys::Keys {
    htui::keys::load_str(&format!("version = 1\n{body}")).expect("the key file loads")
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

/// The `UpdateRepo` patch one press emitted, or a panic naming what was emitted instead.
#[track_caller]
fn repo_patch(emitted: &[Action]) -> RepoPatch {
    match emitted {
        [Action::Store(StoreRequest::UpdateRepo { patch, .. })] => patch.clone(),
        other => panic!("one `UpdateRepo`: {other:?}"),
    }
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

/// One `InferRepoPaths` over `Graphics`, with no home directory: a test never reads the real
/// `~/workspaces` (MOD-147 V10).
async fn infer(backend: &Backend) -> (HierarchySnapshot, InferReport) {
    infer_under(backend, None).await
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

/// `alpha` (primary), `beta` and `gamma`, created in that order, as a bench section.
async fn three_repos(bench: &SectionBench) -> (HierarchySection, HierarchySnapshot) {
    let backend = demo();
    let _ = tree_with_two_repos(&backend).await;
    create_repo_of(&backend, "gamma", Vcs::Git).await;
    let tree = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    (picker_section(bench, tree.clone(), Some(HOME)), tree)
}

// ---- MOD-145 T8: the kind row, folder and archived rows, the archive pane (P21) ----

/// A fixed archive stamp, so a frame never carries the day it ran.
fn archived_on() -> chrono::DateTime<Utc> {
    chrono::DateTime::parse_from_rfc3339("2026-11-01T09:30:00Z")
        .expect("a timestamp")
        .with_timezone(&Utc)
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

/// The tree and the report an inference answers, or a panic naming what came back instead.
#[track_caller]
fn inferred(reply: StoreReply) -> (HierarchySnapshot, InferReport) {
    match reply {
        StoreReply::RepoPathsInferred { tree, report } => (*tree, report),
        other => panic!("expected an inference: {other:?}"),
    }
}

/// One report line for the notice cases.
fn line(name: &str, outcome: InferOutcome) -> RepoInference {
    RepoInference {
        repo: RepoId::new(),
        name: name.to_owned(),
        outcome,
    }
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

mod archive_pane;
mod editor;
mod folder_form;
mod inference;
mod inference_ui;
mod keys;
mod picker;
mod repo_checkouts;
mod repo_paths;
mod section;
mod store;
mod workspace_row;
