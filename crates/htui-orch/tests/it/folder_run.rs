//! MOD-145 T6 end to end: folder and repo-less runs over the production [`GixIsolator`], a
//! `MemStore` and the fake agent (`run_branch`'s shape).
//!
//! A plain folder is copied for `worktree` and `copy` phases and copied back once each step is
//! `done`, or worked in place under `local`; a git repo beside it is merged as ever; a project
//! with no repo runs in a session folder the walk records. A person's edit to a file the agent
//! also changed parks the run with `folder_conflict` and keeps the person's bytes.
//!
//! Folder-only and repo-less cases build the isolator as on a box with no usable `git`, so no
//! `git` child is ever spawned for them; the mixed case opens with [`skip_without_git`].

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use htui_core::fixtures::ids;
use htui_core::model::{
    Gate, Isolation, ItemId, ItemPatch, NewRepo, NewStepGraph, PhaseId, RepoBoxPath, RepoId,
    Resolution, RunId, RunMode, RunStatus, RunStep, SnapshotCandidate, SnapshotPhase, Split,
    StepGraphId, StepGraphPhase, StepStatus, Vcs, VerifyOutcome,
};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{MemStore, ReadStore as _, StoreError, WriteStore as _};
use htui_orch::command::{Command, CommandOutcome, EngineError};
use htui_orch::engine::{DeadWalks, Engine, EngineParts, FirstCandidate, SessionKey, SessionSink};
use htui_orch::fake::{FakeOrchestrator, ScriptedStep};
use htui_orch::isolate::Clock as _;
use htui_orch::isolate::git::testkit::{commit_file, repo_with_one_commit};
use htui_orch::isolate::git::{Cli, not_on_path};
use htui_orch::isolate::{GixIsolator, IsolatorConfig, RepoCheckout};
use htui_orch::secrets::RunSecrets;
use htui_orch::skip_without_git;
use htui_orch::verify::{ShellVerifier, VERIFY_CLASS};

/// An `Engine` over `$fix`'s store, graphs, driver, production isolator and verifier, with
/// `$sink`, bound to `$engine` while `$body` is evaluated (`run_branch`'s `with_engine`).
macro_rules! with_engine {
    ($fix:expr, $sink:expr, |$engine:ident| $body:expr) => {{
        let fix: &Fixture = $fix;
        let graphs = fix.orch.graphs();
        let driver =
            |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| fix.orch.driver_for_key(key);
        let scrubber = MinimalScrubber::new([]);
        let secrets = RunSecrets::none();
        let dead_walks = DeadWalks::new();
        let app = fix
            .orch
            .store
            .app_settings()
            .await
            .expect("MemStore never fails a read");
        let box_profile = fix
            .orch
            .store
            .box_profile(fix.orch.box_id())
            .await
            .expect("MemStore never fails a read")
            .expect("the demo fixture seeds this box");
        let $engine = Engine::new(EngineParts {
            store: &fix.orch.store,
            graphs: &graphs,
            isolator: &fix.isolator,
            verifier: &fix.verifier,
            clock: &fix.orch.clock,
            selector: &FirstCandidate,
            sink: $sink,
            driver: &driver,
            policy: &htui_orch::ask_policy,
            control: &htui_orch::never_cancelled,
            scrubber: &scrubber,
            secrets: &secrets,
            app,
            box_profile,
            box_id: fix.orch.box_id(),
            owner: fix.orch.owner(),
            dead_walks: &dead_walks,
            user: fix.orch.user(),
            tails: htui_orch::Tails::Walk,
            tools: None,
            targets: None,
            components: None,
        });
        $body
    }};
}

/// One repo of a fixture: its id and where this box holds it.
struct Held {
    id: RepoId,
    path: PathBuf,
}

/// The demo project with the repos a case names (the first is primary), `FEAT-3` ungated under
/// `isolation` (the seed's default when `None`), and the production isolator over them.
struct Fixture {
    orch: FakeOrchestrator,
    /// Held for the case's lifetime: dropping it removes every directory below.
    _dir: tempfile::TempDir,
    repos: Vec<Held>,
    isolator: GixIsolator,
    verifier: ShellVerifier,
}

impl Fixture {
    /// `repos` as `(name, kind)`; a folder starts with `a.md`, a git repo with one commit.
    /// `git` `None` builds the isolator as on a box with no usable `git`.
    async fn new(
        repos: &[(&str, Vcs)],
        isolation: Option<Isolation>,
        git: Option<Cli>,
        mutate: impl Fn(&mut StepGraphPhase),
    ) -> Self {
        let orch = FakeOrchestrator::demo();
        orch.store
            .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
            .await
            .expect("the seeded run is queued and cancellable");
        orch.script("review", 1, ScriptedStep::review("approve", "fine"));

        let dir = tempfile::tempdir().expect("a temporary directory");
        let mut held = Vec::new();
        let mut checkouts = BTreeMap::new();
        for (index, (name, vcs)) in repos.iter().enumerate() {
            let path = dir.path().join(name);
            std::fs::create_dir_all(&path).expect("the directory is made");
            if vcs.is_git() {
                repo_with_one_commit(&path);
            } else {
                std::fs::write(path.join("a.md"), "alpha\n").expect("the folder's file");
            }
            let path = std::fs::canonicalize(&path).expect("the directory exists");
            let id = RepoId::new();
            orch.store
                .create_repo(NewRepo {
                    id,
                    project_id: ids::PROJECT_HTUI,
                    name: (*name).to_owned(),
                    remote_url: None,
                    default_branch: vcs.is_git().then(|| "main".to_owned()),
                    is_primary: index == 0,
                    vcs: *vcs,
                })
                .await
                .expect("a fresh repo of the demo project");
            orch.store
                .upsert_repo_box_path(&RepoBoxPath {
                    repo_id: id,
                    box_id: ids::BOX,
                    local_path: path.to_string_lossy().into_owned(),
                    updated_at: htui_orch::engine::truncated(chrono::Utc::now()),
                })
                .await
                .expect("both ids name rows");
            checkouts.insert(
                id,
                RepoCheckout {
                    name: (*name).to_owned(),
                    local_path: path.clone(),
                    is_primary: index == 0,
                    vcs: *vcs,
                },
            );
            held.push(Held { id, path });
        }
        repoint(&orch.store, ids::HTUI_FEAT_3, |phase| {
            if isolation.is_some() {
                phase.isolation = isolation;
            }
            phase.gate = Gate::Never;
            mutate(phase);
        })
        .await;

        let isolator = GixIsolator::with_git(
            IsolatorConfig {
                repos: checkouts,
                scratch_root: dir.path().join("trees"),
                copy_exclude: Vec::new(),
                copy_max_total_bytes: 1 << 30,
                box_id: orch.box_id(),
            },
            git.ok_or_else(not_on_path),
        )
        .expect("the scratch root is outside every checkout");
        let verifier = ShellVerifier::new(
            &BTreeMap::from([(VERIFY_CLASS.to_owned(), 1)]),
            Arc::new(MinimalScrubber::new([])),
            Arc::new(htui_orch::isolate::SystemClock),
        );
        Self {
            orch,
            _dir: dir,
            repos: held,
            isolator,
            verifier,
        }
    }

    /// One command through an `Engine` over the production isolator and verifier.
    async fn dispatch<K: SessionSink>(
        &self,
        sink: &K,
        command: Command,
    ) -> Result<CommandOutcome, EngineError> {
        with_engine!(self, sink, |engine| engine.dispatch(command).await)
    }

    /// `StartRun` of `FEAT-3` over `scope` (`None`: the item's own), unwrapped.
    async fn start<K: SessionSink>(
        &self,
        sink: &K,
        scope: Option<Vec<RepoId>>,
    ) -> (RunId, RunStatus) {
        let outcome = self
            .dispatch(
                sink,
                Command::StartRun {
                    item: ids::HTUI_FEAT_3,
                    mode: RunMode::Manual,
                    repo_scope: scope,
                    workspace: None,
                    on: None,
                },
            )
            .await
            .expect("the graph resolves and the box has a slot");
        let CommandOutcome::Started { run, rest } = outcome else {
            panic!("`StartRun` answers `Started`, not {outcome:?}");
        };
        (run, rest.run)
    }

    /// `FEAT-3` closed out `done`; the summary document's body.
    async fn close_out(&self) -> String {
        let outcome = self
            .dispatch(
                &Writes::none(&self.orch),
                Command::CloseOut {
                    item: ids::HTUI_FEAT_3,
                    resolution: Resolution::Done,
                    names: None,
                    reconfirm: Vec::new(),
                    follow_ups: Vec::new(),
                },
            )
            .await
            .expect("a done run's item closes");
        let CommandOutcome::ClosedOut { summary, .. } = outcome else {
            panic!("`CloseOut` answers `ClosedOut`, not {outcome:?}");
        };
        self.orch
            .store
            .document(summary)
            .await
            .expect("MemStore never fails a read")
            .expect("the summary is written")
            .body
    }

    async fn steps(&self, run: RunId) -> Vec<RunStep> {
        self.orch.steps(run).await
    }
}

/// Repoints `item` at a clone of its graph whose phases `mutate` has edited (`run_branch`'s
/// helper, copied: that module's is private to it).
async fn repoint(store: &MemStore, item: ItemId, mutate: impl Fn(&mut StepGraphPhase)) {
    let row = store
        .item(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture holds the item");
    let graph = store
        .resolve_graph(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the item resolves to a graph");
    let id = StepGraphId::new();
    let clone = store
        .create_step_graph(NewStepGraph {
            id,
            scope: htui_core::model::GraphScope::Project(row.project_id),
            name: format!("{}-folder-run-{id}", row.key),
            description: "a folder_run case's edit of the live graph".to_owned(),
            is_override: false,
        })
        .await
        .expect("the name is fresh");
    for phase in &graph.phases {
        let mut edited = StepGraphPhase {
            id: PhaseId::new(),
            graph_id: clone.id,
            ..phase.phase.clone()
        };
        mutate(&mut edited);
        if edited.split != Split::Divide {
            edited.split = Split::for_fan_out(edited.fan_out);
        }
        store
            .create_phase(&edited)
            .await
            .expect("the clone accepts its phases");
    }
    store
        .update_item(
            item,
            row.version,
            ItemPatch {
                step_graph_id: Some(Some(clone.id)),
                author_id: row.created_by,
                reason: "a folder_run case's edit of the live graph".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");
}

/// `git <args>` in `repo`, its stdout trimmed; a non-zero exit fails the case.
async fn git_out(git: &Cli, repo: &Path, args: &[&str]) -> String {
    let argv: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let exited = git.run("oracle", repo, &argv, &[]).await.expect("git runs");
    assert!(exited.ok(), "git {args:?} failed: {}", exited.stderr);
    exited.stdout.trim().to_owned()
}

/// A [`SessionSink`] standing in for the agent: in the `prd` step it writes `prd.md` into each
/// folder tree and commits `prd.txt` into each git tree, and when `person` is set the person
/// writes those bytes over the source's `a.md` while the agent rewrites the copy's. Then the
/// fake orchestrator writes the output document.
struct Writes<'a> {
    orch: &'a FakeOrchestrator,
    /// Each folder's source, for the person's edit.
    person: Option<(PathBuf, &'a str)>,
    /// Whether the agent writes at all.
    writes: bool,
}

impl<'a> Writes<'a> {
    fn agent(orch: &'a FakeOrchestrator) -> Self {
        Self {
            orch,
            person: None,
            writes: true,
        }
    }

    fn none(orch: &'a FakeOrchestrator) -> Self {
        Self {
            orch,
            person: None,
            writes: false,
        }
    }
}

impl SessionSink for Writes<'_> {
    async fn after_done(
        &self,
        item: ItemId,
        step: &RunStep,
        phase: &SnapshotPhase,
        key: &SessionKey<'_>,
        _done: &htui_agent::event::DoneEvent,
    ) -> Result<(), StoreError> {
        if self.writes && phase.name == "prd" {
            let repos = self.orch.store.repos(ids::PROJECT_HTUI).await?;
            for tree in self.orch.store.step_trees(step.id).await? {
                let path = Path::new(&tree.path);
                let vcs = repos
                    .iter()
                    .find(|repo| repo.id == tree.repo_id)
                    .map_or(Vcs::Git, |repo| repo.vcs);
                if vcs.is_git() {
                    commit_file(path, "prd.txt", "prd\n", "htui test: prd");
                } else {
                    std::fs::write(path.join("prd.md"), "the agent's prd\n")
                        .expect("the agent writes its file");
                    if let Some((source, bytes)) = &self.person {
                        std::fs::write(path.join("a.md"), "the agent's alpha\n")
                            .expect("the agent rewrites a.md");
                        std::fs::write(source.join("a.md"), bytes)
                            .expect("the person rewrites a.md");
                    }
                }
            }
        }
        FakeOrchestrator::after_done(self.orch, item, step, phase, key).await?;
        Ok(())
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

/// (a) A folder-only project under `copy`: the agent's file lands in the folder once its step is
/// `done`, every tree is a `copy` with a count, no commit row is written, the run is `done`,
/// and the close-out summary carries the folder's row.
#[tokio::test]
async fn a_folder_only_run_under_copy_lands_the_edit_in_the_folder() {
    let fix = Fixture::new(
        &[("notes", Vcs::Folder)],
        Some(Isolation::Copy),
        None,
        |_| {},
    )
    .await;
    let notes = &fix.repos[0];

    let (run, status) = fix.start(&Writes::agent(&fix.orch), None).await;
    assert_eq!(status, RunStatus::Done);
    assert_eq!(read(&notes.path.join("prd.md")), "the agent's prd\n");
    assert_eq!(read(&notes.path.join("a.md")), "alpha\n");
    for step in fix.steps(run).await {
        let trees = fix
            .orch
            .store
            .step_trees(step.id)
            .await
            .expect("MemStore never fails a read");
        assert_eq!(trees.len(), 1);
        assert_eq!(trees[0].mode, Isolation::Copy);
        let expected = if step.phase_name == "prd" { 1 } else { 0 };
        assert_eq!(
            trees[0].files_changed,
            Some(expected),
            "{}",
            step.phase_name
        );
        assert!(
            fix.orch
                .store
                .step_commits(step.id)
                .await
                .expect("MemStore never fails a read")
                .is_empty()
        );
    }

    let body = fix.close_out().await;
    assert!(
        body.contains("| notes | 0 | prd | 1 | folder: 1 file changed |"),
        "{body}"
    );
}

/// (b) The same under `local`: the agent works in the folder itself, nothing is copied back,
/// and the close-out row reads `in place`.
#[tokio::test]
async fn a_folder_only_run_under_local_edits_in_place() {
    let fix = Fixture::new(
        &[("notes", Vcs::Folder)],
        Some(Isolation::Local),
        None,
        |_| {},
    )
    .await;
    let notes = &fix.repos[0];

    let (run, status) = fix.start(&Writes::agent(&fix.orch), None).await;
    assert_eq!(status, RunStatus::Done);
    assert_eq!(read(&notes.path.join("prd.md")), "the agent's prd\n");
    for step in fix.steps(run).await {
        let trees = fix
            .orch
            .store
            .step_trees(step.id)
            .await
            .expect("MemStore never fails a read");
        assert_eq!(
            trees
                .iter()
                .map(|tree| (tree.mode, tree.path.clone(), tree.files_changed))
                .collect::<Vec<_>>(),
            [(
                Isolation::Local,
                notes.path.to_string_lossy().into_owned(),
                None
            )]
        );
    }

    let body = fix.close_out().await;
    assert!(
        body.contains("| notes | 0 | prd | 1 | in place |"),
        "{body}"
    );
}

/// (c) A software project with a git repo and a folder under the seed's `worktree`, with no
/// setting changed: the git repo's step is merged `--no-ff` into its `main`, the folder is
/// copied and copied back.
#[tokio::test]
async fn a_mixed_project_merges_the_repo_and_copies_back_the_folder() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(
        &[("core", Vcs::Git), ("notes", Vcs::Folder)],
        None,
        Some(git.clone()),
        |_| {},
    )
    .await;
    let (core, notes) = (&fix.repos[0], &fix.repos[1]);

    let (run, status) = fix
        .start(&Writes::agent(&fix.orch), Some(vec![core.id, notes.id]))
        .await;
    assert_eq!(status, RunStatus::Done);
    let merges = git_out(&git, &core.path, &["rev-list", "--merges", "HEAD"]).await;
    assert!(merges.lines().count() >= 1, "a --no-ff merge: {merges}");
    assert_eq!(read(&core.path.join("prd.txt")), "prd\n");
    assert_eq!(read(&notes.path.join("prd.md")), "the agent's prd\n");
    let prd = fix
        .steps(run)
        .await
        .into_iter()
        .find(|step| step.phase_name == "prd")
        .expect("the prd step");
    let mut modes: Vec<_> = fix
        .orch
        .store
        .step_trees(prd.id)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .map(|tree| (tree.repo_id, tree.mode, tree.files_changed))
        .collect();
    modes.sort_by_key(|(repo, ..)| *repo == notes.id);
    assert_eq!(
        modes,
        [
            (core.id, Isolation::Worktree, None),
            (notes.id, Isolation::Copy, Some(1))
        ]
    );
    let commits: Vec<RepoId> = fix
        .orch
        .store
        .step_commits(prd.id)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .map(|row| row.repo_id)
        .collect();
    assert_eq!(commits, [core.id], "the folder has no commit row");
}

/// (d) A project with no repo and a graph with no `needs_repo` phase runs `done` with no `git`
/// at all (the isolator has none): each step records its session folder, and a verify command
/// runs there rather than being `unavailable` for want of a primary tree.
#[tokio::test]
async fn a_repo_less_run_is_done_in_its_session_folder() {
    let fix = Fixture::new(&[], None, None, |phase| {
        assert!(!phase.needs_repo, "the seed's phases need no repo");
        if phase.name == "prd" {
            phase.verify_command = Some("test -d .".to_owned());
        }
    })
    .await;

    let (run, status) = fix.start(&Writes::none(&fix.orch), None).await;
    assert_eq!(status, RunStatus::Done);
    for step in fix.steps(run).await {
        assert_eq!(step.status, StepStatus::Done);
        assert!(
            fix.orch
                .store
                .step_trees(step.id)
                .await
                .expect("MemStore never fails a read")
                .is_empty()
        );
        let path = step.isolation_path.as_deref().expect("the session folder");
        assert!(
            path.contains(&run.to_string()),
            "{path} is under the run's scratch"
        );
        if step.phase_name == "prd" {
            assert_eq!(step.verify_outcome, Some(VerifyOutcome::Pass));
        }
    }
}

/// (e) A person rewrites the folder's `a.md` while the agent rewrites its copy: the copy-back
/// refuses with `folder_conflict`, the run parks, nothing of the agent's reaches the folder, and
/// the person's bytes are kept.
#[tokio::test]
async fn a_persons_edit_of_the_same_file_parks_the_run() {
    let fix = Fixture::new(&[("notes", Vcs::Folder)], None, None, |_| {}).await;
    let notes = &fix.repos[0];
    let sink = Writes {
        orch: &fix.orch,
        person: Some((notes.path.clone(), "the person's alpha\n")),
        writes: true,
    };

    let (run, status) = fix.start(&sink, None).await;
    assert_eq!(status, RunStatus::AwaitingApproval);
    assert_eq!(read(&notes.path.join("a.md")), "the person's alpha\n");
    assert!(!notes.path.join("prd.md").exists(), "nothing was written");
    let prd = fix
        .steps(run)
        .await
        .into_iter()
        .find(|step| step.phase_name == "prd")
        .expect("the prd step");
    assert_eq!(prd.status, StepStatus::Done);
    let copy = fix
        .orch
        .store
        .step_trees(prd.id)
        .await
        .expect("MemStore never fails a read")[0]
        .path
        .clone();
    let notes_text: Vec<String> = fix
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .map(|note| note.body)
        .collect();
    assert!(
        notes_text.iter().any(|body| body.starts_with(&format!(
            "reconcile refused for step {} at position 0: folder_conflict: notes (copy at {copy}): \
             a.md",
            prd.id
        ))),
        "{notes_text:?}"
    );
}
