//! MOD-44 M1 T7: a docker target end to end over the fake docker CLI and real `git`.
//!
//! The engine runs over [`FakeOrchestrator::driven`]'s store, its target given an image and,
//! through `record_target_probe`, the digest a probe found. Its target operations are
//! [`docker_targets`] over a [`DockerHost`] driving [`FakeDocker`]: prepare creates the run's
//! container and seeds the clone in its run volume, collect brings the run branch home, and the
//! run's end removes the container and its volume. As in `target_run`, the graph's steps commit
//! nothing (decision B), so each case commits into the clone itself, on the fake's directory that
//! stands for the container's `/htui`.
//!
//! Every case opens with [`skip_without_git`] and passes on a box without a usable `git`.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::container::{DockerHost, HostUser};
use htui_agent::docker::testkit::FakeDocker;
use htui_agent::docker::{RUN_ROOT, never_probed, run_name};
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxId, BoxProbe, COLLECT_KEY, COLLECT_POSITION, CollectState, Gate, IntegrateMode, Isolation,
    ItemId, ItemPatch, NewRepo, NewStepGraph, OsFamily, PREPARE_KEY, PREPARE_POSITION, PhaseId,
    RepoBoxPath, RepoId, RunCollect, RunId, RunStatus, SnapshotCandidate, Split, StepGraphId,
    StepGraphPhase, StepId, StepRole, StepStatus, TargetEdit, TargetId, TargetProbe,
    TargetProbeOutcome,
};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{CasOutcome, MemStore, ReadStore as _, WriteStore as _};
use htui_orch::command::{Command, CommandOutcome, EngineError};
use htui_orch::engine::target::{CollectReport, prepare_refused};
use htui_orch::engine::{DeadWalks, Engine, EngineParts, FirstCandidate, SessionKey};
use htui_orch::fake::{FakeOrchestrator, ScriptedStep};
use htui_orch::isolate::Clock as _;
use htui_orch::isolate::git::Cli;
use htui_orch::isolate::git::testkit::repo_with_one_commit;
use htui_orch::isolate::{GixIsolator, IsolatorConfig, RepoCheckout};
use htui_orch::secrets::RunSecrets;
use htui_orch::skip_without_git;
use htui_orch::target::docker::docker_targets;
use htui_orch::target::ops::{ChannelTargets, run_branch, target_dir};
use htui_orch::verify::{ShellVerifier, VERIFY_CLASS};

/// The branch collect moves on this box: `htui/item/<key>` of `FEAT-3`.
const LOCAL_BRANCH: &str = "htui/item/FEAT-3";

/// The name the fixture gives its repo.
const REPO_NAME: &str = "core";

/// The image the target's locator names.
const IMAGE: &str = "htui-test/agents:1";

/// The digest the target's probe recorded: the image the run container is made from.
const DIGEST: &str = "sha256:00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

/// The user the run containers run as: fixed, so the pinned argv holds no host UID.
const USER: HostUser = HostUser {
    uid: 4242,
    gid: 4343,
};

/// An `Engine` over `$fix`'s store, graphs and driver, the production isolator and verifier,
/// and the docker [`ChannelTargets`], bound to `$engine` while `$body` is evaluated
/// (`target_run`'s `with_engine`).
macro_rules! with_engine {
    ($fix:expr, |$engine:ident| $body:expr) => {{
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
            sink: &fix.orch,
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
            targets: Some(&fix.targets),
        });
        $body
    }};
}

/// One repository `core` (a `local` repo with a bare remote), this box's checkout of it,
/// `FEAT-3` ungated in `worktree` isolation, and the driven docker target over [`FakeDocker`].
struct Fixture {
    orch: FakeOrchestrator,
    /// Held for the case's lifetime: dropping it removes every directory below.
    _dir: tempfile::TempDir,
    /// The temporary directory, canonical: the pinned argv names it `<tmp>`.
    root: PathBuf,
    core: RepoId,
    /// This box's checkout of `core`.
    path: PathBuf,
    /// `core`'s `main` when the fixture was built: every clone's base.
    head: String,
    /// The driven target's child box.
    child: BoxId,
    /// The driven docker target.
    target: TargetId,
    fake: FakeDocker,
    host: Arc<DockerHost>,
    isolator: GixIsolator,
    verifier: ShellVerifier,
    targets: ChannelTargets,
    git: Cli,
}

impl Fixture {
    /// The fixture; `probed` gives the target its digest through `record_target_probe`, and the
    /// fake docker the image it names.
    async fn new(git: &Cli, probed: bool) -> Self {
        let orch = FakeOrchestrator::demo();
        orch.store
            .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
            .await
            .expect("the seeded run is queued and cancellable");
        orch.script("review", 1, ScriptedStep::review("approve", "fine"));

        let dir = tempfile::tempdir().expect("a temporary directory");
        let root = std::fs::canonicalize(dir.path()).expect("the directory exists");
        let path = root.join(REPO_NAME);
        std::fs::create_dir_all(&path).expect("the repository directory is made");
        let head = repo_with_one_commit(&path);
        let remote = root.join("core.git");
        git_out(
            git,
            &root,
            &["init", "--quiet", "--bare", &remote.to_string_lossy()],
        )
        .await;
        git_out(
            git,
            &path,
            &[
                "push",
                "--quiet",
                "--",
                &remote.to_string_lossy(),
                "HEAD:refs/heads/main",
            ],
        )
        .await;
        let scratch = root.join("scratch");
        std::fs::create_dir_all(&scratch).expect("a directory");

        let core = RepoId::new();
        orch.store
            .create_repo(NewRepo {
                id: core,
                project_id: ids::PROJECT_HTUI,
                name: REPO_NAME.to_owned(),
                remote_url: Some(remote.to_string_lossy().into_owned()),
                default_branch: "main".to_owned(),
                is_primary: true,
            })
            .await
            .expect("the demo project has no repo yet");
        set_mode(&orch.store, core, IntegrateMode::Local).await;
        orch.store
            .upsert_repo_box_path(&RepoBoxPath {
                repo_id: core,
                box_id: ids::BOX,
                local_path: path.to_string_lossy().into_owned(),
                updated_at: htui_orch::engine::truncated(chrono::Utc::now()),
            })
            .await
            .expect("both ids name rows");
        repoint(&orch.store, ids::HTUI_FEAT_3, |phase| {
            phase.isolation = Some(Isolation::Worktree);
            phase.gate = Gate::Never;
        })
        .await;

        let (child, target) = orch.driven().await;
        let row = orch
            .store
            .target(target)
            .await
            .expect("MemStore never fails a read");
        let edited = orch
            .store
            .edit_target(
                target,
                row.updated_at,
                TargetEdit {
                    name: None,
                    locator: Some(serde_json::json!({ "image": IMAGE })),
                },
            )
            .await
            .expect("the target takes an image");
        assert!(matches!(edited, CasOutcome::Applied(_)), "{edited:?}");

        let fake = FakeDocker::new(root.join("docker"));
        if probed {
            fake.add_image(DIGEST, DIGEST);
            let at = orch.clock.now();
            orch.store
                .record_target_probe(&TargetProbe {
                    target,
                    at,
                    outcome: TargetProbeOutcome::Probed {
                        child: BoxProbe {
                            box_id: child,
                            os_version: "test linux".to_owned(),
                            cpu: "test cpu".to_owned(),
                            ram_mb: None,
                            gpu_present: false,
                            gpu_vendor: None,
                            tools: Vec::new(),
                            probed_tags: Vec::new(),
                            htui_version: env!("CARGO_PKG_VERSION").to_owned(),
                            spec_digest: "0".repeat(64),
                            probed_at: at,
                        },
                        os_family: OsFamily::Linux,
                        arch: "x86_64".to_owned(),
                        image_digest: DIGEST.to_owned(),
                    },
                })
                .await
                .expect("the bound child takes the probe");
        }

        let isolator = GixIsolator::new(IsolatorConfig {
            repos: BTreeMap::from([(
                core,
                RepoCheckout {
                    name: REPO_NAME.to_owned(),
                    local_path: path.clone(),
                    is_primary: true,
                },
            )]),
            scratch_root: root.join("trees"),
            copy_exclude: Vec::new(),
            copy_max_total_bytes: 1 << 30,
            box_id: orch.box_id(),
        })
        .expect("the scratch root is outside the checkout");
        let verifier = ShellVerifier::new(
            &BTreeMap::from([(VERIFY_CLASS.to_owned(), 1)]),
            Arc::new(MinimalScrubber::new([])),
            Arc::new(htui_orch::isolate::SystemClock),
        );
        let host = Arc::new(DockerHost::new(
            DockerCli::at(fake.program()),
            orch.box_id(),
            USER,
            root.join("bin").join("htui"),
        ));
        let targets = docker_targets(
            Arc::clone(&host),
            git.clone(),
            BTreeMap::from([(core, path.clone())]),
            scratch,
        );
        Self {
            orch,
            _dir: dir,
            root,
            core,
            path,
            head,
            child,
            target,
            fake,
            host,
            isolator,
            verifier,
            targets,
            git: git.clone(),
        }
    }

    /// `FEAT-3` enqueued on the driven target and claimed: the outcome of the claim.
    async fn claim(&self) -> (RunId, CommandOutcome) {
        let run = self
            .orch
            .enqueue_driven(ids::HTUI_FEAT_3)
            .await
            .expect("the driven target is runnable in tests");
        let outcome = with_engine!(self, |engine| engine.claim(run).await)
            .expect("the driven run is claimed");
        (run, outcome)
    }

    /// [`Self::claim`], which parks at collect: prepare made the container and seeded the clone.
    async fn start(&self) -> RunId {
        let (run, outcome) = self.claim().await;
        let CommandOutcome::Started { rest, .. } = outcome else {
            panic!("`claim` answers `Started`, not {outcome:?}");
        };
        assert_eq!(rest.run, RunStatus::AwaitingApproval, "parked at collect");
        assert!(self.orch.run(run).await.is_driven());
        run
    }

    /// `Command::Collect`, then the driving box's collect (this box drives).
    async fn collect(&self, run: RunId) -> CollectReport {
        let outcome = with_engine!(self, |engine| engine
            .dispatch(Command::Collect {
                run,
                consents: Vec::new()
            })
            .await)
        .expect("the run waits at collect");
        assert!(
            matches!(outcome, CommandOutcome::CollectRequested { run: requested } if requested == run),
            "{outcome:?}"
        );
        self.collect_run(run)
            .await
            .expect("the driving box collects")
    }

    /// The driving box's collect alone.
    async fn collect_run(&self, run: RunId) -> Result<CollectReport, EngineError> {
        with_engine!(self, |engine| Box::pin(engine.collect_run(run)).await)
    }

    /// The clone's directory on the fake's view of the container: `<container>/htui/<dir>`.
    fn clone_dir(&self, run: RunId) -> PathBuf {
        self.fake
            .container_dir(&run_name(run))
            .join(RUN_ROOT.trim_start_matches('/'))
            .join(target_dir(run, self.core))
    }

    /// Commits `file` on the clone's run branch, in the fake container's directory, where a
    /// transport's step would (decision B), and returns the new tip.
    async fn commit_in_clone(&self, run: RunId, file: &str) -> String {
        let clone = self.clone_dir(run);
        std::fs::write(clone.join(file), "the work\n").expect("the file is written");
        git_out(&self.git, &clone, &["add", "--", file]).await;
        git_out(
            &self.git,
            &clone,
            &[
                "-c",
                "user.name=Agent",
                "-c",
                "user.email=agent@localhost",
                "commit",
                "--quiet",
                "-m",
                "the work",
            ],
        )
        .await;
        git_out(&self.git, &clone, &["rev-parse", "HEAD"]).await
    }

    /// The run's only `run_collect` row, `core`'s.
    async fn collect_row(&self, run: RunId) -> RunCollect {
        let rows = self
            .orch
            .store
            .run_collects(run)
            .await
            .expect("MemStore never fails a read");
        assert_eq!(rows.len(), 1, "{rows:?}");
        rows.into_iter().next().expect("one row")
    }

    /// `FEAT-3`'s note bodies.
    async fn notes(&self) -> Vec<String> {
        self.orch
            .store
            .notes(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .map(|note| note.body)
            .collect()
    }

    /// The branch `name` of this box's checkout, if it exists.
    async fn local(&self, name: &str) -> Option<String> {
        let argv = [
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{name}"),
        ];
        let argv: Vec<&OsStr> = argv.iter().map(OsStr::new).collect();
        let exited = self
            .git
            .run("oracle", &self.path, &argv, &[])
            .await
            .expect("git runs");
        exited.ok().then(|| exited.stdout.trim().to_owned())
    }

    /// This box's checkout as "nothing changed here" compares it: every ref but the walk's own
    /// step branches (`htui/<step>`, the isolator's, decision B), and its status with ignored
    /// files.
    async fn checkout_state(&self) -> (Vec<String>, String) {
        let refs = git_out(
            &self.git,
            &self.path,
            &["for-each-ref", "--format=%(refname) %(objectname)"],
        )
        .await;
        let refs = refs
            .lines()
            .filter(|line| {
                line.strip_prefix("refs/heads/htui/")
                    .and_then(|rest| rest.split_once(' '))
                    .is_none_or(|(name, _)| name.parse::<StepId>().is_err())
            })
            .map(str::to_owned)
            .collect();
        let status = git_out(
            &self.git,
            &self.path,
            &["status", "--porcelain", "--ignored"],
        )
        .await;
        (refs, status)
    }

    /// The status of the run's stage row `key`, and its position.
    async fn stage(&self, run: RunId, key: &str) -> Option<(i32, StepStatus)> {
        self.orch
            .steps(run)
            .await
            .into_iter()
            .find(|step| step.role == StepRole::Stage && step.node_key.as_deref() == Some(key))
            .map(|step| (step.position, step.status))
    }

    /// The fake's containers, by name, sorted.
    fn containers(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.fake.root().join("containers"))
            .expect("the fake's containers directory")
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| !name.contains(".tmp."))
            .collect();
        names.sort();
        names
    }

    /// The fake's calls, each joined with spaces, its ids and paths named (see [`Self::named`]).
    fn calls(&self, run: RunId) -> Vec<String> {
        self.fake
            .calls()
            .iter()
            .map(|call| self.named(run, call))
            .collect()
    }

    /// One call with its variable parts named: the run `<run>`, this box `<box>`, the target
    /// `<target>`, the repo `<repo>`, the image digest `<digest>`, the clone's base `<base>`, the
    /// temporary directory `<tmp>`, and an exec's `sh -c <EXEC_WRAPPER> htui-exec <token>`
    /// `<wrapper>`.
    fn named(&self, run: RunId, call: &[String]) -> String {
        let mut words: Vec<String> = Vec::with_capacity(call.len());
        let mut iter = call.iter().peekable();
        while let Some(word) = iter.next() {
            if word == "sh"
                && iter.peek().is_some_and(|next| *next == "-c")
                && call.first().is_some_and(|first| first == "exec")
            {
                // `sh -c <EXEC_WRAPPER> htui-exec <token>`: the channel's wrapper.
                let _ = (iter.next(), iter.next(), iter.next(), iter.next());
                words.push("<wrapper>".to_owned());
                continue;
            }
            words.push(word.clone());
        }
        words
            .join(" ")
            .replace(&run.to_string(), "<run>")
            .replace(&self.orch.box_id().to_string(), "<box>")
            .replace(&self.target.to_string(), "<target>")
            .replace(&self.core.to_string(), "<repo>")
            .replace(DIGEST, "<digest>")
            .replace(&self.head, "<base>")
            .replace(&self.root.to_string_lossy().into_owned(), "<tmp>")
    }
}

/// `repo.integrate` written through the store's own writer.
async fn set_mode(store: &MemStore, repo: RepoId, mode: IntegrateMode) {
    let row = store
        .repos(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|row| row.id == repo)
        .expect("the fixture made the repo");
    let outcome = store
        .update_repo(
            repo,
            row.updated_at,
            htui_core::model::RepoPatch {
                integrate: Some(Some(mode)),
                ..htui_core::model::RepoPatch::default()
            },
        )
        .await
        .expect("the repo is there");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
}

/// Repoints `item` at a clone of its graph whose phases `mutate` has edited (`target_run`'s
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
            name: format!("{}-target-docker-{id}", row.key),
            description: "a target_docker case's edit of the live graph".to_owned(),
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
                reason: "a target_docker case's edit of the live graph".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");
}

/// `git <args>` in `repo` on this box, its stdout trimmed; a non-zero exit fails the case.
async fn git_out(git: &Cli, repo: &Path, args: &[&str]) -> String {
    let argv: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let exited = git.run("oracle", repo, &argv, &[]).await.expect("git runs");
    assert!(exited.ok(), "git {args:?} failed: {}", exited.stderr);
    exited.stdout.trim().to_owned()
}

/// The happy path: prepare creates `htui-run-<run>` and seeds the clone in its run volume at
/// `/htui/htui-runs/<run>/<repo>`, which the child box records; nothing moves on this box before
/// collect; the test commits in the clone, collect brings `htui/item/FEAT-3` home, the run is
/// `done`, and its end removes the container, then its volume.
#[tokio::test]
async fn target_docker_a_run_is_prepared_in_its_container_collected_and_removed() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, true).await;
    let before = fix.checkout_state().await;

    let run = fix.start().await;
    let name = run_name(run);

    // Prepare: the container runs, labelled for this box, the run and the target.
    assert_eq!(fix.fake.status(&name).as_deref(), Some("running"));
    assert_eq!(
        fix.fake.labels(&name),
        [
            ("htui.box".to_owned(), fix.orch.box_id().to_string()),
            ("htui.role".to_owned(), "run".to_owned()),
            ("htui.run".to_owned(), run.to_string()),
            ("htui.target".to_owned(), fix.target.to_string()),
        ]
    );
    assert_eq!(
        fix.stage(run, PREPARE_KEY).await,
        Some((PREPARE_POSITION, StepStatus::Done))
    );
    // The clone is seeded in the run volume, at this box's `main`, on the run branch.
    let clone = fix.clone_dir(run);
    assert_eq!(
        git_out(&git, &clone, &["symbolic-ref", "HEAD"]).await,
        format!("refs/heads/{}", run_branch(run))
    );
    assert_eq!(
        git_out(&git, &clone, &["rev-parse", "HEAD"]).await,
        fix.head
    );
    // The child box's checkout of the repo is the absolute path inside the container.
    let paths = fix
        .orch
        .store
        .repo_box_paths(fix.core)
        .await
        .expect("MemStore never fails a read");
    let in_container = format!("{RUN_ROOT}/htui-runs/{run}/{}", fix.core);
    assert!(
        paths
            .iter()
            .any(|path| path.box_id == fix.child && path.local_path == in_container),
        "{paths:?}"
    );
    let row = fix.collect_row(run).await;
    assert_eq!(
        (row.state, row.target_dir.as_str()),
        (CollectState::Waiting, target_dir(run, fix.core).as_str())
    );

    // Nothing in this box's checkout changed before collect.
    assert_eq!(fix.checkout_state().await, before);
    assert_eq!(
        fix.stage(run, COLLECT_KEY).await,
        Some((COLLECT_POSITION, StepStatus::AwaitingApproval))
    );

    let tip = fix.commit_in_clone(run, "feature.txt").await;
    let report = fix.collect(run).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.orch.run(run).await.status, RunStatus::Done);
    assert_eq!(fix.collect_row(run).await.state, CollectState::Collected);
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip));

    // The run's end: the container, then its volume, and nothing of the run is left.
    let calls = fix.calls(run);
    assert_eq!(
        calls[calls.len() - 2..],
        [
            "rm -f htui-run-<run>".to_owned(),
            "volume rm htui-run-<run>".to_owned()
        ]
    );
    assert_eq!(fix.fake.status(&name), None);
    assert!(
        !fix.fake.volumes().contains(&name),
        "{:?}",
        fix.fake.volumes()
    );
    assert!(
        !fix.fake.container_dir(&name).exists(),
        "the container's directory is gone"
    );
    // The target's home volume stays: logins live there.
    assert_eq!(
        fix.fake.volumes(),
        [htui_agent::docker::home_volume(fix.target)]
    );
}

/// Prepare on a target no probe gave a digest fails the run with `never_probed`, and leaves no
/// container and no volume behind.
#[tokio::test]
async fn target_docker_a_target_never_probed_fails_the_run_and_leaves_nothing() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, false).await;
    let before = fix.checkout_state().await;

    let (run, outcome) = fix.claim().await;
    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("`claim` answers `Started`, not {outcome:?}");
    };
    assert_eq!(rest.run, RunStatus::Failed, "{rest:?}");
    let row = fix.orch.run(run).await;
    assert_eq!(row.status, RunStatus::Failed);
    assert_eq!(
        row.failure,
        Some(prepare_refused(
            "driven docker",
            &never_probed("driven docker")
        ))
    );

    assert_eq!(fix.containers(), Vec::<String>::new());
    assert_eq!(fix.fake.volumes(), Vec::<String>::new());
    assert!(
        fix.calls(run).iter().all(|call| !call.starts_with("run ")),
        "{:?}",
        fix.calls(run)
    );
    assert_eq!(fix.checkout_state().await, before);
}

/// Cancelling a run parked at collect removes its container and its volume.
#[tokio::test]
async fn target_docker_cancelling_a_parked_run_removes_its_container() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, true).await;
    let run = fix.start().await;
    let name = run_name(run);
    assert_eq!(fix.fake.status(&name).as_deref(), Some("running"));

    let outcome = with_engine!(&fix, |engine| engine
        .dispatch(Command::CancelRun { run })
        .await)
    .expect("a parked run is cancellable");
    assert!(
        matches!(outcome, CommandOutcome::Cancelled { .. }),
        "{outcome:?}"
    );
    assert_eq!(fix.orch.run(run).await.status, RunStatus::Cancelled);
    assert_eq!(fix.fake.status(&name), None);
    assert!(
        !fix.fake.volumes().contains(&name),
        "{:?}",
        fix.fake.volumes()
    );
    assert!(!fix.fake.container_dir(&name).exists());
}

/// A container stopped while its run waits at collect is started again by collect's `open`,
/// and the collect goes through.
#[tokio::test]
async fn target_docker_a_stopped_container_is_started_again_by_collect() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, true).await;
    let run = fix.start().await;
    let name = run_name(run);
    let tip = fix.commit_in_clone(run, "feature.txt").await;

    fix.fake.set_status(&name, "exited");
    let seen = fix.fake.calls().len();
    let report = fix.collect(run).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip));
    let calls = fix.calls(run);
    assert_eq!(
        calls[seen..seen + 2],
        [
            "container inspect -f {{.State.Status}} htui-run-<run>".to_owned(),
            "start htui-run-<run>".to_owned(),
        ]
    );
    assert_eq!(fix.fake.status(&name), None, "removed at the run's end");
}

/// A container and its volume removed under a parked run: collect's `open` makes a new, empty
/// one, the collect is refused with the sentence of the `git` it ran over the channel, that the
/// clone is not there, and the run stays parked.
#[tokio::test]
async fn target_docker_a_container_removed_under_a_parked_run_is_refused() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, true).await;
    let run = fix.start().await;
    let name = run_name(run);
    fix.commit_in_clone(run, "feature.txt").await;

    fix.host
        .remove_run(run)
        .await
        .expect("the container and its volume are removed");
    assert_eq!(fix.fake.status(&name), None);

    let report = fix.collect(run).await;
    assert_eq!(report.rest.run, RunStatus::AwaitingApproval, "{report:?}");
    assert_eq!(fix.orch.run(run).await.status, RunStatus::AwaitingApproval);
    let row = fix.collect_row(run).await;
    assert_eq!(row.state, CollectState::Refused);
    let refusal = row.refusal.expect("a refused row has its reason");
    let dir = target_dir(run, fix.core);
    assert!(
        refusal.starts_with(&format!("git rev-parse in {dir} on the target failed: "))
            && refusal.ends_with("No such file or directory"),
        "the refusal says the clone is gone: {refusal}"
    );
    let notes = fix.notes().await;
    assert!(
        notes.iter().any(|note| note.ends_with(&refusal)),
        "the item is told why: {notes:?}"
    );
    assert_eq!(fix.local(LOCAL_BRANCH).await, None);
    assert_eq!(
        fix.stage(run, COLLECT_KEY).await,
        Some((COLLECT_POSITION, StepStatus::AwaitingApproval))
    );
    assert_eq!(fix.fake.status(&name).as_deref(), Some("running"));
}

/// The sweep removes the container of a run made terminal behind the engine's back, and keeps
/// the container of a live one.
#[tokio::test]
async fn target_docker_the_sweep_removes_an_ended_runs_container_and_keeps_a_live_one() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, true).await;
    let ended = fix.start().await;
    fix.orch
        .store
        .finish_run(ended, RunStatus::Cancelled, None, fix.orch.clock.now())
        .await
        .expect("the parked run ends behind the engine's back");
    let live = fix.start().await;
    let (ended_name, live_name) = (run_name(ended), run_name(live));
    assert_eq!(
        fix.containers(),
        {
            let mut both = vec![ended_name.clone(), live_name.clone()];
            both.sort();
            both
        },
        "the ended run's container outlived it"
    );

    let swept =
        with_engine!(&fix, |engine| engine.sweep_run_hosts().await).expect("the sweep answers");
    assert_eq!(swept, [ended]);
    assert_eq!(fix.containers(), std::slice::from_ref(&live_name));
    assert!(!fix.fake.volumes().contains(&ended_name));
    assert!(fix.fake.volumes().contains(&live_name));
    assert_eq!(fix.fake.status(&live_name).as_deref(), Some("running"));
}

/// The docker argv of one whole run, prepare to removal (the PRD's "no process left" metric over
/// the fake): the container is made from the digest, every exec runs at `/htui` in it, and the
/// run's end removes the container and its volume.
#[tokio::test]
async fn target_docker_the_argv_of_one_whole_run_is_pinned() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(&git, true).await;
    let run = fix.start().await;
    fix.commit_in_clone(run, "feature.txt").await;
    let report = fix.collect(run).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");

    // The walk runs on this box (decision B) and makes no docker call.
    let clone = "exec -w /htui htui-run-<run> <wrapper> git -C htui-runs/<run>/<repo>";
    let want: Vec<String> = [
        // Prepare's `open`: the container is absent, so its image, its run volume and the
        // target's home volume are made sure of, then it is made from the digest and its volume
        // roots handed to the user.
        "container inspect -f {{.State.Status}} htui-run-<run>".to_owned(),
        "image inspect --format {{.Id}} <digest>".to_owned(),
        "volume create --label htui.box=<box> --label htui.role=run --label htui.run=<run> \
         --label htui.target=<target> htui-run-<run>"
            .to_owned(),
        "volume create --label htui.box=<box> --label htui.role=home --label htui.target=<target> \
         htui-home-<target>"
            .to_owned(),
        "run -d --name htui-run-<run> --label htui.box=<box> --label htui.role=run \
         --label htui.run=<run> --label htui.target=<target> --init --pull never \
         --user 4242:4343 -e HOME=/home/htui --workdir /htui \
         --mount type=volume,src=htui-run-<run>,dst=/htui \
         --mount type=volume,src=htui-home-<target>,dst=/home/htui \
         --mount type=bind,src=<tmp>/bin/htui,dst=/opt/htui/bin/htui,readonly \
         --entrypoint sleep <digest> 2147483647"
            .to_owned(),
        "exec -u 0:0 htui-run-<run> chown 4242:4343 /htui /home/htui".to_owned(),
        // The seed, at `/htui`, through the relative clone directory.
        "exec -w /htui htui-run-<run> <wrapper> git --git-dir=htui-runs/<run>/<repo>/.git config \
         --local --get htui.seededBase"
            .to_owned(),
        "exec -w /htui htui-run-<run> <wrapper> ls -A -- htui-runs/<run>/<repo>".to_owned(),
        "exec -w /htui htui-run-<run> <wrapper> git init --quiet -- htui-runs/<run>/<repo>"
            .to_owned(),
        "exec -i -w /htui htui-run-<run> <wrapper> git -C htui-runs/<run>/<repo> index-pack \
         --stdin --fix-thin"
            .to_owned(),
        format!("{clone} update-ref refs/heads/htui/run/<run> <base>"),
        format!("{clone} checkout --quiet htui/run/<run> --"),
        format!("{clone} remote add -- origin <tmp>/core.git"),
        format!("{clone} config remote.origin.pushurl no-push-from-htui-target"),
        format!("{clone} config htui.seededBase <base>"),
        // Collect's `open`: the container runs, so it is used as it is.
        "container inspect -f {{.State.Status}} htui-run-<run>".to_owned(),
        format!("{clone} rev-parse --verify --quiet refs/heads/htui/run/<run>^{{commit}}"),
        format!("{clone} bundle create - refs/heads/htui/run/<run> ^<base>"),
        // The run's end: the container, then its volume. Nothing is left running.
        "rm -f htui-run-<run>".to_owned(),
        "volume rm htui-run-<run>".to_owned(),
    ]
    .into();
    assert_eq!(fix.calls(run), want);
    assert_eq!(fix.containers(), Vec::<String>::new());
}
