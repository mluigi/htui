//! MOD-47 M3 T9: an enrolled target's run, end to end over Postgres.
//!
//! One real Postgres 18 (the demo database), a live `htui server` on loopback `ws://` with its
//! `htui_hint` bridge, and an enrolled worker that holds **no DSN**: a `RemoteWorkerStore` plus
//! the worker loop and the self-probe loop of `htui worker --enrolled`. The person's side is the
//! TUI's run runtime over a second `PgStore` client with its own checkout of the repo. Git is real
//! (tempdirs, a `file://` "remote"); the agent is scripted, and its commit is made in the worker's
//! clone just before the branch is staged, where an agent would have made it.
//!
//! Each case opens with `skip_without_git!` and `testkit::SKIP` and passes on a box without either.
#![cfg(feature = "testkit")]

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use chrono::Utc;
use htui::cli::EnrollArgs;
use htui::enrolled_probe::{ENROLLED_PROBE_EVERY, spawn_probe_loop};
use htui::run_worker::{LiveChats, OrchReply, OrchRequest, RunServed, StepAuthor, TuiRuns as _};
use htui::server_cmd::{
    create_token_with_store, enroll_worker_with_reader, revoke_worker_with_store, spawn_hint_bridge,
};
use htui::store_worker::{Origin, RequestEnvelope, StoreReply, StoreRequest, serve};
use htui_agent::conformance::{Script, ScriptEvent};
use htui_agent::driver::{AgentDriver, DriverCaps};
use htui_agent::event::{DoneEvent, DriverEvent, StopReason};
use htui_agent::fake::FakeDriver;
use htui_agent::registry::{DriverFactory, TransportBuilder};
use htui_core::fixtures::{edit_agent, ids};
use htui_core::model::{
    Agent, AgentBox, AgentId, Billing, BoxEdit, BoxId, CollectConsent, CollectState, DocumentId,
    ENROLLED_BUNDLE_CAP, ItemId, NewDocument, NewRepo, RepoId, Run, RunCollect, RunId, RunMode,
    RunStatus, RunStep, SnapshotPhase, TargetBinding, TargetStatus, Transport, Vcs,
};
use htui_core::store::{CasOutcome, ReadStore, WorkerHost as _, WriteStore as _};
use htui_orch::fake::{FakeIsolator, FakeVerifier};
use htui_orch::isolate::git::SCRUBBED_ENV;
use htui_orch::isolate::git::testkit::repo_with_one_commit;
use htui_orch::target::collect::{CollectOutcome, CollectRefusal};
use htui_orch::target::enrolled::{EnrolledParts, enrolled_targets};
use htui_orch::target::ops::{
    CollectRepo, OpsFuture, PlaceRepo, PrepareRepo, RunPlace, StagedCollect, TargetOps,
};
use htui_orch::target::seed::{PUSH_REFUSED, PrepareRefusal, Seeded};
use htui_orch::{Command, CommandOutcome, Isolator, Verifier};
use htui_server::{
    EnrolledBoxConfig, RemoteWorkerConfig, RemoteWorkerStore, ServerState, WorkerKeyStore, router,
    serve as serve_http,
};
use htui_store::{Backend, CacheStore, PgStore, testkit};
use htui_worker::worker::{self, WorkerConfig};
use htui_worker::{Role, RunRuntime, Unaddressed};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

/// How long a case waits for a row to reach the state it expects.
const PATIENCE: Duration = Duration::from_secs(60);

/// D1: the longest a hint may take to get a queued run claimed. The worker's poll is longer than
/// this, so a claim inside it is the hint's.
const CLAIM_WITHIN: Duration = Duration::from_secs(4);

/// The worker's periods: a poll far longer than [CLAIM_WITHIN].
const WORKER: WorkerConfig = WorkerConfig {
    poll: Duration::from_secs(8),
    box_beat: Duration::from_secs(5),
    grace: Duration::ZERO,
};

/// `git` in `dir`, location variables scrubbed, an empty home.
fn git(dir: &Path, args: &[&str]) -> String {
    let mut command = std::process::Command::new("git");
    command.arg("-C").arg(dir).args(args);
    for key in SCRUBBED_ENV {
        command.env_remove(key);
    }
    let out = command
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?} in {dir:?}: {out:?}");
    String::from_utf8(out.stdout)
        .expect("utf-8")
        .trim()
        .to_owned()
}

/// One document of the phase's output kind per step; a review approves.
#[derive(Debug)]
struct OutputAuthor;

impl StepAuthor for OutputAuthor {
    fn document(&self, item: ItemId, step: &RunStep, phase: &SnapshotPhase) -> Option<NewDocument> {
        let body = if phase.name == "review" {
            "---\nverdict: approve\n---\nfine"
        } else {
            "authored"
        };
        Some(NewDocument {
            id: DocumentId::new(),
            item_id: item,
            kind: phase.output_kind.clone(),
            title: format!("{} (attempt {})", phase.output_kind, step.attempt),
            body: body.to_owned(),
            produced_by_step_id: Some(step.id),
            created_by: ids::USER,
            created_at: Utc::now(),
        })
    }
}

/// Every session plays one turn and ends it.
#[derive(Debug)]
struct Walks;

impl TransportBuilder for Walks {
    fn build(
        &self,
        agent: &Agent,
        _on_box: Option<&AgentBox>,
        caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, htui_agent::error::DriverError> {
        Ok(Box::new(FakeDriver::new(
            agent.name.clone(),
            caps,
            Script::one_turn(vec![ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
                stop_reason: StopReason::EndTurn,
            }))]),
        )))
    }
}

/// What the agent would leave in the clone: the real enrolled targets, with a commit made on the
/// run branch just before the branch is staged.
#[derive(Debug)]
struct Committing {
    inner: Arc<dyn TargetOps>,
    /// The worker's run root, which `target_dir` is relative to.
    root: PathBuf,
    files: Vec<(&'static str, &'static str)>,
    tips: Mutex<Vec<String>>,
}

impl Committing {
    fn commit(&self, req: &CollectRepo) {
        let clone = self.root.join(&req.target_dir);
        for (path, body) in &self.files {
            let file = clone.join(path);
            std::fs::create_dir_all(file.parent().expect("a parent")).expect("a directory");
            std::fs::write(&file, body).expect("the file is written");
            git(&clone, &["add", "--", path]);
        }
        git(
            &clone,
            &[
                "-c",
                "user.name=Agent",
                "-c",
                "user.email=agent@localhost",
                "commit",
                "--quiet",
                "--no-verify",
                "-m",
                "the agent's work",
            ],
        );
        let tip = git(&clone, &["rev-parse", "HEAD"]);
        self.tips
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(tip);
    }

    fn tip(&self) -> String {
        self.tips
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .last()
            .cloned()
            .expect("the run branch was staged")
    }
}

impl TargetOps for Committing {
    fn clone_path(&self, binding: &TargetBinding, dir: &str) -> PathBuf {
        self.inner.clone_path(binding, dir)
    }

    fn prepare<'a>(
        &'a self,
        binding: &'a TargetBinding,
        req: &'a PrepareRepo,
    ) -> OpsFuture<'a, Result<Seeded, PrepareRefusal>> {
        self.inner.prepare(binding, req)
    }

    fn collect<'a>(
        &'a self,
        binding: &'a TargetBinding,
        req: &'a CollectRepo,
    ) -> OpsFuture<'a, Result<CollectOutcome, CollectRefusal>> {
        self.inner.collect(binding, req)
    }

    fn stage_collect<'a>(
        &'a self,
        binding: &'a TargetBinding,
        req: &'a CollectRepo,
    ) -> OpsFuture<'a, Result<StagedCollect, CollectRefusal>> {
        Box::pin(async move {
            self.commit(req);
            self.inner.stage_collect(binding, req).await
        })
    }

    fn open<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
    ) -> OpsFuture<'a, Result<(), String>> {
        self.inner.open(binding, run)
    }

    fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, Result<(), String>> {
        self.inner.release(run)
    }

    fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>> {
        self.inner.held()
    }

    fn place<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
        repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, Result<Option<RunPlace>, String>> {
        self.inner.place(binding, run, repos)
    }

    fn place_held<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
        repos: &'a [PlaceRepo],
    ) -> OpsFuture<'a, Result<Option<RunPlace>, String>> {
        self.inner.place_held(binding, run, repos)
    }
}

/// The lease owner a runtime's engine claims under. The runtime keeps it private; its `Debug`
/// names it, and the enrolled targets that upload under its fence need the same one.
fn owner_of(runtime: &impl std::fmt::Debug) -> Uuid {
    let text = format!("{runtime:?}");
    let at = text
        .find("owner: ")
        .expect("the runtime's Debug names its owner")
        + "owner: ".len();
    Uuid::parse_str(&text[at..at + 36]).expect("the owner is a uuid")
}

/// What a case varies.
struct Opts {
    /// Files the agent commits in the clone.
    files: Vec<(&'static str, &'static str)>,
    /// The worker's bundle cap.
    bundle_cap: u64,
}

impl Opts {
    fn new() -> Self {
        Self {
            files: vec![("agent.txt", "work\n")],
            bundle_cap: ENROLLED_BUNDLE_CAP,
        }
    }
}

/// The worker loop and the probe loop of an enrolled box, and how to stop them.
struct Worker {
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
    probe_stop: CancellationToken,
    probe: tokio::task::JoinHandle<()>,
}

/// The whole stack of one case.
struct World {
    db: testkit::TestDb,
    _root: tempfile::TempDir,
    /// The "remote" the worker clones from over `file://`.
    remote: PathBuf,
    /// The person's checkout, a clone of the remote.
    b_host: PathBuf,
    /// The worker's run root.
    a_root: PathBuf,
    repo: RepoId,
    box_id: BoxId,
    target_name: String,
    committing: Arc<Committing>,
    remote_store: RemoteWorkerStore,
    worker: Option<Worker>,
    shutdown: CancellationToken,
    server: Option<tokio::task::JoinHandle<Result<(), std::io::Error>>>,
    hints: Option<(tokio::task::JoinHandle<()>, tokio::task::JoinHandle<()>)>,
    backend: Backend,
    tui: Option<htui::run_worker::RunRuntime>,
    seq: u64,
}

/// The demo's agents disabled and one scripted `acp` row, ready on `box_id`.
async fn seed_agent(store: &PgStore) -> AgentId {
    for summary in store.agents().await.expect("the fixture's agents") {
        let mut row = summary.agent;
        row.enabled = false;
        edit_agent(store, &row).await.expect("the row is disabled");
    }
    let agent_id = AgentId::new();
    let at = Utc::now();
    store
        .upsert_agent(
            &Agent {
                id: agent_id,
                name: "scripted".to_owned(),
                transport: Transport::Acp,
                billing: Billing::Subscription,
                models: Vec::new(),
                default_model: Some("sonnet".to_owned()),
                launch: json!({ "command": "unused", "args": [] }),
                settings: json!({}),
                enabled: true,
                created_at: at,
                updated_at: at,
            },
            None,
        )
        .await
        .expect("the scripted row lands");
    agent_id
}

fn agent_on(agent_id: AgentId, box_id: BoxId) -> AgentBox {
    let at = Utc::now();
    AgentBox {
        agent_id,
        box_id,
        enabled: true,
        version: Some("0.0.0-fake".to_owned()),
        path: None,
        probed_at: Some(at),
        quota: None,
        quota_at: None,
        updated_at: at,
        probe: Some(json!({ "status": "ready", "source": "probe" })),
    }
}

impl World {
    /// The stack up to a queued-run-ready enrolled target, or `None` (after the skip sentence)
    /// without git or a Postgres server.
    async fn new(opts: Opts) -> Option<Self> {
        htui_orch::skip_without_git!()?;
        let db = testkit::demo_db().await?;
        let root = tempfile::tempdir().expect("a throwaway root");
        let remote = root.path().join("remote");
        let b_host = root.path().join("b-host");
        let a_root = root.path().join("a-root");
        let b_root = root.path().join("b-root");
        let server_root = root.path().join("server");
        let worker_dir = root.path().join("worker");
        for dir in [&a_root, &b_root, &server_root, &worker_dir] {
            std::fs::create_dir_all(dir).expect("a directory");
        }
        repo_with_one_commit(&remote);
        let cloned = std::process::Command::new("git")
            .arg("clone")
            .arg("--quiet")
            .arg(&remote)
            .arg(&b_host)
            .output()
            .expect("git runs");
        assert!(cloned.status.success(), "clone: {cloned:?}");

        // The data: the scripted agent, the repo (its remote is the file:// one: the enrolled box
        // has no checkout of its own), an ungated graph, and a free item.
        let agent_id = seed_agent(&db.store).await;
        db.store
            .upsert_agent_box(&agent_on(agent_id, db.store.this_box()))
            .await
            .expect("the agent is ready on the person's box");
        let repo = RepoId::new();
        db.store
            .create_repo(NewRepo {
                id: repo,
                project_id: ids::PROJECT_HTUI,
                name: "htui".to_owned(),
                remote_url: Some(format!("file://{}", remote.display())),
                default_branch: Some("main".to_owned()),
                is_primary: true,
                vcs: Vcs::Git,
            })
            .await
            .expect("the demo project has no repo yet");
        sqlx::query(
            "UPDATE step_graph_phase SET gate = 'never', gate_hard = false WHERE graph_id = $1",
        )
        .bind(ids::GRAPH_HTUI_FEAT.as_uuid())
        .execute(&db.pool)
        .await
        .expect("the FEAT graph is ungated");
        // `FEAT-3` is seeded queued under a live run; cancelling it frees the item.
        db.store
            .finish_run(ids::RUN_2, RunStatus::Cancelled, None, Utc::now())
            .await
            .expect("the seeded run is cancellable");

        // M1: the server, and one enrolled box.
        let control = db.store.clone();
        let created =
            create_token_with_store(&control, "enrolled-run".to_owned(), 60, control.this_user())
                .await
                .expect("an enrolment token");
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let shutdown = CancellationToken::new();
        let state = ServerState::new(control.clone())
            .with_shutdown(shutdown.clone())
            .with_revocation_check_interval(Duration::from_millis(100));
        let sessions = state.sessions.clone();
        let hints = spawn_hint_bridge(control.clone(), sessions, shutdown.clone());
        let server = tokio::spawn(serve_http(listener, None, router(state), shutdown.clone()));
        let base_url = format!("http://{addr}");
        let key_path = worker_dir.join("worker.key");
        let config_path = worker_dir.join("enrolled.toml");
        let args = EnrollArgs {
            server: base_url,
            token_stdin: true,
            target_name: Some("enrolled-e2e".to_owned()),
            key_file: Some(key_path.clone()),
            ca_cert: None,
            config_path: Some(config_path.clone()),
            json: false,
        };
        let mut token = Cursor::new(format!("{}\n", *created.token).into_bytes());
        let enrolled =
            enroll_worker_with_reader(&args, &mut token, false, Some(&worker_dir), |_| {
                panic!("the keyring is not touched with --key-file")
            })
            .await
            .expect("the worker enrols");
        let cfg = EnrolledBoxConfig::load(&config_path).expect("the enrolled config");
        let key = WorkerKeyStore::load_key_file(&key_path).expect("the worker key");
        let remote_store = RemoteWorkerStore::connect(RemoteWorkerConfig::new(
            Url::parse(&cfg.server_url).expect("a server URL"),
            key,
        ))
        .await
        .expect("the worker connects with no DSN");

        // The worker: the real enrolled targets of its box over the remote store's bundle seam,
        // and a runtime of the worker role over a scripted agent.
        let mut factory = DriverFactory::new();
        factory.register("acp", Box::new(Walks));
        let runtime: RunRuntime<RemoteWorkerStore, Unaddressed> = RunRuntime::with_parts(
            Arc::new(FakeIsolator::new()) as Arc<dyn Isolator>,
            Arc::new(FakeVerifier::new()) as Arc<dyn Verifier>,
            factory,
        )
        .with_author(Arc::new(OutputAuthor))
        .with_role(Role::Worker);
        let committing = Arc::new(Committing {
            inner: enrolled_targets(EnrolledParts {
                box_id: enrolled.box_id,
                server_id: "enrolled-run".to_owned(),
                checkouts: [].into(),
                run_root: a_root.clone(),
                tools: None,
                bundles: remote_store.collect_bundles(),
                bundle_cap: opts.bundle_cap,
                owner: owner_of(&runtime),
            }),
            root: a_root.clone(),
            files: opts.files,
            tips: Mutex::new(Vec::new()),
        });
        let runtime = runtime.with_targets(Arc::clone(&committing) as Arc<dyn TargetOps>);
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(worker::run_with(
            remote_store.clone(),
            runtime,
            WORKER,
            Some(remote_store.wake_notify()),
            async move {
                let _ = stopped.await;
            },
        ));
        let probe_stop = CancellationToken::new();
        let probe = spawn_probe_loop(
            remote_store.clone(),
            ENROLLED_PROBE_EVERY,
            probe_stop.clone(),
        );

        // The person's side: the TUI's runtime over a second client, with its own checkout.
        let cache_root = root.path().join("cache");
        std::fs::create_dir_all(&cache_root).expect("a directory");
        let cache = CacheStore::open(&cache_root, "enrolled-run-pg", PgStore::schema_version())
            .await
            .expect("a fresh mirror");
        let backend = Backend::Online {
            pg: db.store.clone(),
            cache,
        };
        let mut factory = DriverFactory::new();
        factory.register("acp", Box::new(Walks));
        let person = enrolled_targets(EnrolledParts {
            box_id: db.store.this_box(),
            server_id: "enrolled-run".to_owned(),
            checkouts: [(repo, b_host.clone())].into(),
            run_root: b_root,
            tools: None,
            bundles: db.store.collect_bundles(),
            bundle_cap: ENROLLED_BUNDLE_CAP,
            owner: Uuid::new_v4(),
        });
        let tui: htui::run_worker::RunRuntime = RunRuntime::with_parts(
            Arc::new(FakeIsolator::new()) as Arc<dyn Isolator>,
            Arc::new(FakeVerifier::new()) as Arc<dyn Verifier>,
            factory,
        )
        .with_author(Arc::new(OutputAuthor))
        .with_targets(person);

        let world = Self {
            db,
            _root: root,
            remote,
            b_host,
            a_root,
            repo,
            box_id: enrolled.box_id,
            target_name: enrolled.target_name,
            committing,
            remote_store,
            worker: Some(Worker {
                stop: Some(stop),
                task,
                probe_stop,
                probe,
            }),
            shutdown,
            server: Some(server),
            hints: Some(hints),
            backend,
            tui: Some(tui),
            seq: 0,
        };

        // D5: the worker's own probe makes the target ready and records the box's tags and agents.
        world
            .until("the enrolled target reads ready", |w| async move {
                w.target_status().await == TargetStatus::Ready
            })
            .await;
        let probed = world
            .db
            .store
            .agent_boxes(world.box_id)
            .await
            .expect("the agent rows read");
        assert!(
            probed.iter().any(|row| row.agent_id == agent_id),
            "the probe recorded the scripted agent on the enrolled box: {probed:?}"
        );
        // The probe measured a real machine that has no `unused` tool: the scripted agent is
        // made ready there, and the box takes the demo box's tags, so the item is startable on it.
        world
            .db
            .store
            .upsert_agent_box(&agent_on(agent_id, world.box_id))
            .await
            .expect("the agent is ready on the enrolled box");
        let boxes = world.db.store.boxes().await.expect("boxes");
        let here = boxes
            .iter()
            .find(|record| record.row.id == world.db.store.this_box())
            .expect("the person's box")
            .row
            .clone();
        let there = boxes
            .iter()
            .find(|record| record.row.id == world.box_id)
            .expect("the enrolled box")
            .row
            .clone();
        let mut tags = here.declared_tags.clone();
        tags.extend(here.probed_tags.iter().cloned());
        tags.extend(there.probed_tags.iter().cloned());
        tags.sort_unstable();
        tags.dedup();
        let edited = world
            .db
            .store
            .edit_box(
                world.box_id,
                there.edit_version,
                BoxEdit {
                    declared_tags: Some(tags),
                    quirks: None,
                    executor: None,
                },
            )
            .await
            .expect("the enrolled box takes the edit");
        assert!(matches!(edited, CasOutcome::Applied(_)), "{edited:?}");
        let project = world
            .db
            .store
            .project(ids::PROJECT_HTUI)
            .await
            .expect("the project reads")
            .expect("htui is there");
        let target = world.target_id().await;
        let set = world
            .db
            .store
            .set_project_target(ids::PROJECT_HTUI, project.updated_at, Some(target))
            .await
            .expect("the project's version is current");
        assert!(matches!(set, CasOutcome::Applied(_)), "{set:?}");
        Some(world)
    }

    async fn target_id(&self) -> htui_core::model::TargetId {
        let StoreReply::Targets(snapshot) = serve(&self.backend, &StoreRequest::Targets).await
        else {
            panic!("the targets answer");
        };
        snapshot
            .rows
            .iter()
            .find(|row| row.target.name == self.target_name)
            .expect("the enrolled row")
            .target
            .id
    }

    async fn target_status(&self) -> TargetStatus {
        let StoreReply::Targets(snapshot) = serve(&self.backend, &StoreRequest::Targets).await
        else {
            panic!("the targets answer");
        };
        snapshot
            .rows
            .iter()
            .find(|row| row.target.name == self.target_name)
            .expect("the enrolled row")
            .status
    }

    /// Polls `check` until it holds, for [PATIENCE].
    async fn until<'a, F, Fut>(&'a self, what: &str, mut check: F)
    where
        F: FnMut(&'a Self) -> Fut,
        Fut: Future<Output = bool>,
    {
        let deadline = Instant::now() + PATIENCE;
        while !check(self).await {
            assert!(Instant::now() < deadline, "timed out waiting: {what}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// One command from the TUI, its tasks settled, and its raw answer.
    async fn command_reply(&mut self, command: Command) -> StoreReply {
        self.seq += 1;
        let seq = self.seq;
        let tui = self.tui.as_mut().expect("the TUI is still running");
        let (replies, mut answers) = tokio::sync::mpsc::unbounded_channel();
        let served = tui
            .serve(
                &self.backend,
                &replies,
                &RequestEnvelope {
                    seq,
                    origin: Origin::App,
                    request: StoreRequest::Orch(OrchRequest::Command(command)),
                },
                &LiveChats::default(),
            )
            .await;
        assert!(matches!(served, RunServed::Deferred), "{served:?}");
        assert!(tui.settle(PATIENCE).await.is_empty(), "no TUI task stuck");
        drop(replies);
        let mut reply = None;
        while let Ok(envelope) = answers.try_recv() {
            if envelope.seq == seq && !matches!(envelope.reply, StoreReply::RunStream(_)) {
                reply = Some(envelope.reply);
            }
        }
        reply.expect("the command was answered")
    }

    async fn command(&mut self, command: Command) -> CommandOutcome {
        match self.command_reply(command).await {
            StoreReply::Orch(OrchReply::Done(outcome)) => *outcome,
            other => panic!("expected a command outcome, got {other:?}"),
        }
    }

    /// `R` on `item` from the person's box: the run it queued.
    async fn start(&mut self, item: ItemId) -> Run {
        match self
            .command(Command::StartRun {
                item,
                mode: RunMode::Manual,
                repo_scope: None,
                workspace: None,
                on: None,
            })
            .await
        {
            CommandOutcome::Started { run, rest } => {
                assert_eq!(rest.run, RunStatus::Queued, "the person's box only queues");
                self.run(run).await
            }
            other => panic!("a start answers Started, got {other:?}"),
        }
    }

    async fn run(&self, run: RunId) -> Run {
        ReadStore::run(&self.db.store, run)
            .await
            .expect("the run reads")
            .expect("the run exists")
    }

    async fn collects(&self, run: RunId) -> Vec<RunCollect> {
        self.db
            .store
            .run_collects(run)
            .await
            .expect("the rows read")
    }

    async fn has_bundle(&self, run: RunId) -> bool {
        self.db
            .store
            .collect_bundles()
            .expect("the seam")
            .meta(run, self.repo)
            .await
            .expect("the meta reads")
            .is_some()
    }

    /// `FEAT-3` started, claimed by the worker on the hint and parked at `collect` with its
    /// branch uploaded.
    async fn parked(&mut self) -> RunId {
        let queued = self.start(ids::HTUI_FEAT_3).await;
        assert_eq!(queued.executing_box_id, None, "D1: nobody holds it yet");
        assert_eq!(queued.target_box_id, self.box_id);
        let run = queued.id;
        let at = Instant::now();
        self.until("the worker claims the run", |w| async move {
            w.run(run).await.executing_box_id == Some(w.box_id)
        })
        .await;
        assert!(
            at.elapsed() < CLAIM_WITHIN,
            "the hint wakes the worker within {CLAIM_WITHIN:?}, not at its {:?} poll: {:?}",
            WORKER.poll,
            at.elapsed()
        );
        self.until("the run parks at collect", |w| async move {
            w.run(run).await.status == RunStatus::AwaitingApproval
        })
        .await;
        assert!(self.has_bundle(run).await, "the branch was uploaded");
        // A parked run gives its lease back at the worker's next sweep; a collect before that
        // leaves its rows `requested` for the driving box's command poll (not what is pinned here).
        self.until(
            "the worker gives the parked run's lease back",
            |w| async move {
                w.run(run)
                    .await
                    .lease_expires_at
                    .is_none_or(|at| at <= Utc::now())
            },
        )
        .await;
        run
    }

    /// The directory of `run`'s clone on the worker.
    fn clone_dir(&self, run: RunId) -> PathBuf {
        let dir = self.a_root.join("htui-runs").join(run.to_string());
        let entry = std::fs::read_dir(&dir)
            .expect("the run's directory on the worker")
            .next()
            .expect("one repo in it")
            .expect("an entry");
        entry.path()
    }

    /// The directories of the worker's run root that still hold a clone.
    fn clones(&self) -> usize {
        std::fs::read_dir(self.a_root.join("htui-runs")).map_or(0, |entries| {
            entries
                .filter(|entry| {
                    entry.as_ref().is_ok_and(|entry| {
                        std::fs::read_dir(entry.path()).is_ok_and(|mut dir| dir.next().is_some())
                    })
                })
                .count()
        })
    }

    /// The tips of the person's checkout's `htui/` branches.
    fn local_tips(&self) -> Vec<String> {
        git(
            &self.b_host,
            &["for-each-ref", "--format=%(objectname)", "refs/heads/htui/"],
        )
        .lines()
        .map(str::to_owned)
        .collect()
    }

    /// The person's checkout holds `run`'s local branch at a commit of its own, off the base: the
    /// branch the run's tip would rewrite. Answers that commit.
    fn diverge(&self, branch: &str) -> String {
        git(&self.b_host, &["switch", "--quiet", "--create", branch]);
        std::fs::write(self.b_host.join("local.txt"), "the person's own\n").expect("a file");
        git(&self.b_host, &["add", "--", "local.txt"]);
        git(
            &self.b_host,
            &[
                "-c",
                "user.name=Person",
                "-c",
                "user.email=person@localhost",
                "commit",
                "--quiet",
                "--no-verify",
                "-m",
                "the person's work",
            ],
        );
        let tip = git(&self.b_host, &["rev-parse", "HEAD"]);
        git(&self.b_host, &["switch", "--quiet", "-"]);
        tip
    }

    /// Everything stopped and the database dropped.
    async fn finish(mut self) {
        if let Some(mut tui) = self.tui.take() {
            tui.shutdown(Duration::ZERO).await;
        }
        if let Some(mut worker) = self.worker.take() {
            if let Some(stop) = worker.stop.take() {
                let _ = stop.send(());
            }
            let _ = worker.task.await;
            worker.probe_stop.cancel();
            let _ = worker.probe.await;
        }
        self.remote_store.close();
        self.shutdown.cancel();
        if let Some((listener, forwarder)) = self.hints.take() {
            let _ = tokio::join!(listener, forwarder);
        }
        if let Some(server) = self.server.take() {
            let _ = server.await;
        }
        let _ = &self.remote;
        self.db.store.pool().close().await;
        self.db.drop_db().await;
    }
}

/// Whether `reply` is `CollectRequested` for `run`.
fn requested(outcome: &CommandOutcome, run: RunId) -> bool {
    matches!(outcome, CommandOutcome::CollectRequested { run: id } if *id == run)
}

/// D1, D2, D3: the whole road. A queued run is claimed by the enrolled worker on the hint, cloned
/// from the "remote", committed to, staged and uploaded; the person's `Collect` takes it over and
/// lands the branch by compare-and-swap; the run ends `done`, the bundle rows go and the worker
/// sweeps its clone. Nothing under the clone can push.
#[tokio::test(flavor = "multi_thread")]
async fn an_enrolled_run_is_queued_claimed_staged_and_collected_by_the_person() {
    let Some(mut world) = World::new(Opts::new()).await else {
        return;
    };
    let run = world.parked().await;

    // Nothing pushes from the worker's clone.
    let clone = world.clone_dir(run);
    assert_eq!(
        git(&clone, &["remote", "get-url", "--push", "origin"]),
        PUSH_REFUSED
    );
    assert_eq!(
        git(&clone, &["remote", "get-url", "origin"]),
        format!("file://{}", world.remote.display()),
        "the clone came from the repo's remote"
    );
    assert_eq!(
        world.local_tips(),
        Vec::<String>::new(),
        "nothing landed yet"
    );
    assert_eq!(world.clones(), 1, "the worker's clone exists");
    let states: Vec<_> = world
        .collects(run)
        .await
        .into_iter()
        .map(|c| c.state)
        .collect();
    assert_eq!(states, [CollectState::Waiting]);

    let outcome = world
        .command(Command::Collect {
            run,
            consents: Vec::new(),
        })
        .await;
    assert!(requested(&outcome, run), "{outcome:?}");

    assert_eq!(world.local_tips(), [world.committing.tip()]);
    let row = world.run(run).await;
    assert_eq!(row.status, RunStatus::Done);
    assert_eq!(
        row.executing_box_id,
        Some(world.db.store.this_box()),
        "the person's box took it over"
    );
    let states: Vec<_> = world
        .collects(run)
        .await
        .into_iter()
        .map(|c| c.state)
        .collect();
    assert_eq!(states, [CollectState::Collected]);
    assert!(!world.has_bundle(run).await, "the bundle rows are dropped");
    assert!(
        world
            .db
            .store
            .pending_collects(world.db.store.this_box())
            .await
            .expect("pending collects read")
            .is_empty()
    );
    world
        .until(
            "the worker sweeps its clone",
            |w| async move { w.clones() == 0 },
        )
        .await;
    world.finish().await;
}

/// D3: a history the run rewrites needs the person's consent. A collect without it leaves the row
/// `needs_consent`, the bundle and the run parked, and the person's branch where it was; the
/// consent the row asked for moves it by compare-and-swap.
#[tokio::test(flavor = "multi_thread")]
async fn a_rewritten_history_needs_consent_and_lands_once_it_is_given() {
    let Some(mut world) = World::new(Opts::new()).await else {
        return;
    };
    let run = world.parked().await;
    let [row] = &world.collects(run).await[..] else {
        panic!("one repo");
    };
    let local = world.diverge(&row.local_branch);
    let branch = row.local_branch.clone();

    let outcome = world
        .command(Command::Collect {
            run,
            consents: Vec::new(),
        })
        .await;
    assert!(requested(&outcome, run), "{outcome:?}");
    let [asked] = &world.collects(run).await[..] else {
        panic!("one repo");
    };
    assert_eq!(asked.state, CollectState::NeedsConsent, "{asked:?}");
    assert_eq!(asked.local_tip.as_deref(), Some(local.as_str()));
    assert_eq!(world.run(run).await.status, RunStatus::AwaitingApproval);
    assert!(
        world.has_bundle(run).await,
        "the bundle waits for the answer"
    );
    assert_eq!(
        git(&world.b_host, &["rev-parse", &branch]),
        local,
        "nothing moved"
    );

    let consent = CollectConsent::asked(asked).expect("the row asks for a consent");
    assert!(consent.force, "a rewrite is forced: {consent:?}");
    let outcome = world
        .command(Command::Collect {
            run,
            consents: vec![(world.repo, consent)],
        })
        .await;
    assert!(requested(&outcome, run), "{outcome:?}");
    assert_eq!(
        git(&world.b_host, &["rev-parse", &branch]),
        world.committing.tip()
    );
    assert_eq!(world.run(run).await.status, RunStatus::Done);
    assert!(!world.has_bundle(run).await, "the bundle rows are dropped");
    world.finish().await;
}

/// D3: a branch over the bundle cap is refused with the sentence naming the repo and the cap, the
/// run fails, and nothing was uploaded.
#[tokio::test(flavor = "multi_thread")]
async fn a_branch_over_the_cap_is_refused_and_the_run_fails() {
    let Some(mut world) = World::new(Opts {
        bundle_cap: 64,
        ..Opts::new()
    })
    .await
    else {
        return;
    };
    let run = world.start(ids::HTUI_FEAT_3).await.id;
    world
        .until("the run fails at staging", |w| async move {
            w.run(run).await.status == RunStatus::Failed
        })
        .await;
    let failure = world.run(run).await.failure.expect("a failed run says why");
    assert!(
        failure.contains("could not stage repo `htui` for collect"),
        "{failure}"
    );
    assert!(
        failure.contains("64"),
        "the sentence names the cap: {failure}"
    );
    assert!(!world.has_bundle(run).await, "nothing was uploaded");
    world.finish().await;
}

/// D5, M2 D3: revoking the box's credentials mid-run. The target reads `unreachable`, the worker
/// is closed out, the parked run and its bundle stay in Postgres, and the person's collect still
/// lands the branch: nothing of the branch needed the worker any more.
#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_worker_leaves_the_parked_run_collectable() {
    let Some(mut world) = World::new(Opts::new()).await else {
        return;
    };
    let run = world.parked().await;
    let revoked = world.remote_store.revoked_token();

    revoke_worker_with_store(&world.db.store, &world.box_id.to_string())
        .await
        .expect("the worker is revoked");
    tokio::time::timeout(Duration::from_secs(10), revoked.cancelled())
        .await
        .expect("the worker's link is closed by the revocation");
    world
        .until("the target reads unreachable", |w| async move {
            w.target_status().await == TargetStatus::Unreachable
        })
        .await;
    assert_eq!(world.run(run).await.status, RunStatus::AwaitingApproval);
    assert!(world.has_bundle(run).await, "the bundle is in Postgres");

    let outcome = world
        .command(Command::Collect {
            run,
            consents: Vec::new(),
        })
        .await;
    assert!(requested(&outcome, run), "{outcome:?}");
    assert_eq!(world.local_tips(), [world.committing.tip()]);
    assert_eq!(world.run(run).await.status, RunStatus::Done);
    world.finish().await;
}

/// D1, D5: a run started on a revoked box's target is refused `NotReady`, with the item untouched
/// and no run written.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_run_on_a_revoked_target_is_refused_not_ready() {
    let Some(mut world) = World::new(Opts::new()).await else {
        return;
    };
    revoke_worker_with_store(&world.db.store, &world.box_id.to_string())
        .await
        .expect("the worker is revoked");
    world
        .until("the target reads unreachable", |w| async move {
            w.target_status().await == TargetStatus::Unreachable
        })
        .await;
    let before = ReadStore::runs(&world.db.store, ids::HTUI_FEAT_3)
        .await
        .expect("runs read")
        .len();

    let reply = world
        .command_reply(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await;
    let said = format!("{reply:?}");
    assert!(
        said.contains("is unreachable; probe it before starting a run on it"),
        "{said}"
    );
    let after = ReadStore::runs(&world.db.store, ids::HTUI_FEAT_3)
        .await
        .expect("runs read")
        .len();
    assert_eq!(after, before, "no run was written");
    world.finish().await;
}
