//! A backlog item walked by the real run engine over a real `agy` step.
//!
//! The chat seam has had live cases for a while (`htui/tests/it/chat_live_agy.rs`); nothing had
//! driven the orchestrator itself with a real agent. Here `RunRuntime` is assembled the way
//! production assembles it, except for the store (a `MemStore`) and the box's repository rows: the
//! production driver factory (the real ACP `agy` adapter), the real `GixIsolator` over a throwaway
//! git repository and the real `ShellVerifier` for the phase's check command. The graph is one
//! phase, ungated, in worktree isolation; its `verify_command` is the check.
//!
//! `#[ignore]` by default: each case spawns the ~1.9 GB `agy_acp_server.par` and spends tokens of
//! the maintainer's own subscription. `agy` bills by subscription, so the run cap (USD) cannot
//! bound it; the phase's `deadline_seconds` and the case's own timeout do. Run by hand:
//!
//! ```text
//! cargo test -p htui-worker --all-features --test it live_agy_run:: -- --ignored --nocapture --test-threads=1
//! ```
//!
//! The model is pinned to [`MODEL`] by setting `agent.default_model` on the case's copy of the
//! `agy` row (rung 2 of the model ladder); the seed's own list predates the `gemini-4-*` family.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use chrono::Utc;
use htui_agent::probe::{
    ProbeContext, ProbeEnv, ProbeOutcome, ProbeStatus, SpawnTier2, probe_agent,
};
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::{edit_agent, ids};
use htui_core::model::{
    DocumentId, Gate, Isolation, ItemId, NewDocument, NewItem, NewRepo, NewStepGraph, PhaseId,
    RepoBoxPath, RepoId, RunId, RunMode, RunStatus, RunStep, SnapshotPhase, Split, StepGraphId,
    StepGraphPhase,
};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{MemStore, ReadStore as _, WriteStore as _};
use htui_orch::Command;
use htui_orch::isolate::git::testkit::repo_with_one_commit;
use htui_orch::isolate::{GixIsolator, IsolatorConfig, RepoCheckout};
use htui_orch::verify::{ShellVerifier, VERIFY_CLASS};
use htui_store::Backend;
use htui_worker::{
    LiveChats, OrchRequest, ReplySink, RunReply, RunRequest, RunRuntime, StepAuthor,
};
use serde_json::json;

/// The cheapest of the `Gemini 4 Hydrogen` tiers `agy models` lists.
const MODEL: &str = "gemini-4-hydrogen-low";

/// One step attempt's wall clock, in seconds: the phase's `deadline_seconds`.
const STEP_DEADLINE: i32 = 240;

/// How long a case waits for the walk before it calls the run stuck.
const WALK_TIMEOUT: Duration = Duration::from_secs(300);

/// The answers the runtime gives, kept so a failed case can print them.
#[derive(Debug, Clone, Default)]
struct TestSink(Arc<StdMutex<Vec<(u64, RunReply)>>>);

impl ReplySink for TestSink {
    type Addr = u64;
    type Subscriber = u64;

    fn subscriber(addr: &u64) -> u64 {
        *addr
    }

    fn send(&self, to: &u64, reply: RunReply) {
        self.0.lock().expect("the sink").push((*to, reply));
    }
}

/// Production has the agent write its output document through an MCP tool; this runtime has no
/// tool host, so the test writes one per step and the run is judged on everything else.
#[derive(Debug)]
struct OutputAuthor;

impl StepAuthor for OutputAuthor {
    fn document(&self, item: ItemId, step: &RunStep, phase: &SnapshotPhase) -> Option<NewDocument> {
        Some(NewDocument {
            id: DocumentId::new(),
            item_id: item,
            kind: phase.output_kind.clone(),
            title: format!("{} (attempt {})", phase.output_kind, step.attempt),
            body: "authored by the test".to_owned(),
            produced_by_step_id: Some(step.id),
            created_by: ids::USER,
            created_at: Utc::now(),
        })
    }
}

/// What a walk left in the store.
struct Walked {
    store: MemStore,
    run: RunId,
    status: RunStatus,
    steps: Vec<RunStep>,
    /// The first step's session events, as `(kind, text-or-json)`.
    events: Vec<(String, String)>,
    /// The step tree's path, if the isolator reported one (the repo is removed with `_dir`).
    tree: Option<std::path::PathBuf>,
    _dir: tempfile::TempDir,
}

/// Walks one item whose single phase is `verify` over `task`, on a real `agy`.
async fn walk(task: &str, verify: Option<&str>) -> Walked {
    // ---------------------------------------------------------------------------------------
    // The throwaway repository, its scratch root, and the demo store around them.
    // ---------------------------------------------------------------------------------------
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().join("core");
    std::fs::create_dir_all(&path).expect("the repository directory is made");
    repo_with_one_commit(&path);
    let path = std::fs::canonicalize(&path).expect("the repository directory exists");

    let store = MemStore::demo();
    store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("the seeded run is queued and cancellable");

    // ---------------------------------------------------------------------------------------
    // Only `agy` is enabled; it is pinned to MODEL and allowed to act without asking, so a
    // write tool call cannot park the run on a permission request nobody answers.
    // ---------------------------------------------------------------------------------------
    let mut agy = None;
    for summary in store.agents().await.expect("the registry reads") {
        let mut row = summary.agent;
        if row.name == "agy" {
            row.default_model = Some(MODEL.to_owned());
            row.settings["permission"]["default"] = json!("allow");
            agy = Some(edit_agent(&store, &row).await.expect("the row is edited"));
        } else {
            row.enabled = false;
            edit_agent(&store, &row).await.expect("the row is disabled");
        }
    }
    let agy = agy.expect("the fixture carries `agy`");

    // The probe over the (edited) seed row: the recorded launch carries the `--uid=` the adapter
    // needs on Linux (`chat_live_agy.rs`), and only a `ready` row is selectable.
    let ctx = ProbeContext {
        env: ProbeEnv::host(dir.path().to_path_buf()),
        now: Utc::now(),
    };
    let row = match probe_agent(&agy, ids::BOX, None, &ctx, &SpawnTier2::default()).await {
        ProbeOutcome::Row(row) => row,
        ProbeOutcome::Kept { reason } => panic!("the probe wrote nothing: {reason}"),
    };
    let status = row
        .probe
        .as_ref()
        .map_or("<none>", |p| p["status"].as_str().unwrap_or("<none>"));
    assert_eq!(
        status,
        ProbeStatus::Ready.as_str(),
        "precondition: `agy` probes `{status}` on this box; log it in first (Settings > Agents)"
    );
    store
        .upsert_agent_box(&row)
        .await
        .expect("the probed row lands");

    // ---------------------------------------------------------------------------------------
    // The repo, the one-phase graph and the item.
    // ---------------------------------------------------------------------------------------
    let core = RepoId::new();
    store
        .create_repo(NewRepo {
            id: core,
            project_id: ids::PROJECT_HTUI,
            name: "core".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the demo project has no repo yet");
    store
        .upsert_repo_box_path(&RepoBoxPath {
            repo_id: core,
            box_id: ids::BOX,
            local_path: path.to_string_lossy().into_owned(),
            updated_at: htui_orch::engine::truncated(Utc::now()),
        })
        .await
        .expect("both ids name rows");

    let seed_item = store
        .item(ids::HTUI_FEAT_3)
        .await
        .expect("the read answers")
        .expect("the demo holds the item");
    let seed_graph = store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("the read answers")
        .expect("the item resolves to a graph");
    let template = seed_graph
        .phases
        .iter()
        .find(|p| p.phase.name == "implement")
        .unwrap_or(&seed_graph.phases[0])
        .phase
        .clone();
    println!("phase template: {}", template.name);
    let graph = StepGraphId::new();
    store
        .create_step_graph(NewStepGraph {
            id: graph,
            scope: htui_core::model::GraphScope::Project(ids::PROJECT_HTUI),
            name: format!("live-agy-{graph}"),
            description: "one agy phase, ungated".to_owned(),
            is_override: false,
        })
        .await
        .expect("the name is fresh");
    let mut phase = StepGraphPhase {
        id: PhaseId::new(),
        graph_id: graph,
        position: 0,
        gate: Gate::Never,
        gate_hard: false,
        retry_limit: 0,
        input_kinds: Vec::new(),
        isolation: Some(Isolation::Worktree),
        verify_command: verify.map(str::to_owned),
        deadline_seconds: Some(STEP_DEADLINE),
        ..template
    };
    phase.split = Split::for_fan_out(phase.fan_out);
    store
        .create_phase(&phase)
        .await
        .expect("the graph takes its phase");

    let item = store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: seed_item.kind_id,
            title: "live agy run".to_owned(),
            body: task.to_owned(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: Some(graph),
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("the item mints")
        .id;

    // ---------------------------------------------------------------------------------------
    // The runtime: production drivers, real isolator and verifier.
    // ---------------------------------------------------------------------------------------
    let isolator = GixIsolator::new(IsolatorConfig {
        repos: BTreeMap::from([(
            core,
            RepoCheckout {
                name: "core".to_owned(),
                local_path: path.clone(),
                is_primary: true,
                vcs: htui_core::model::Vcs::Git,
            },
        )]),
        scratch_root: dir.path().join("trees"),
        copy_exclude: Vec::new(),
        copy_max_total_bytes: 1 << 30,
        box_id: ids::BOX,
    })
    .expect("the scratch root is outside the checkout");
    let verifier = ShellVerifier::new(
        &BTreeMap::from([(VERIFY_CLASS.to_owned(), 1)]),
        Arc::new(MinimalScrubber::new([])),
        Arc::new(htui_orch::isolate::SystemClock),
    );
    let mut runtime = RunRuntime::<Backend, TestSink>::with_parts(
        Arc::new(isolator),
        Arc::new(verifier),
        DriverFactory::production(),
    )
    .with_author(Arc::new(OutputAuthor))
    .with_sweep_every(Duration::from_secs(3600));

    let backend = Backend::memory(store.clone());
    let sink = TestSink::default();
    runtime
        .serve_request(
            &backend,
            &sink,
            1,
            RunRequest::Orch(OrchRequest::Command(Command::StartRun {
                item,
                mode: RunMode::Manual,
                repo_scope: None,
                workspace: None,
                on: None,
            })),
            &LiveChats::default(),
        )
        .await;
    let stuck = runtime.settle(WALK_TIMEOUT).await;

    // ---------------------------------------------------------------------------------------
    // What it left.
    // ---------------------------------------------------------------------------------------
    for (addr, reply) in sink.0.lock().expect("the sink").iter() {
        println!("reply @{addr}: {reply:?}");
    }
    assert!(
        stuck.is_empty(),
        "the walk did not end within {WALK_TIMEOUT:?}: {stuck:?}"
    );
    let run = store
        .runs(item)
        .await
        .expect("the read answers")
        .into_iter()
        .next()
        .expect("StartRun made a run");
    let steps = store.run_steps(run.id).await.expect("the read answers");
    println!("run {} -> {:?}", run.id, run.status);
    for step in &steps {
        println!(
            "  step {} {:?} model={:?}",
            step.id, step.status, step.model
        );
    }
    let mut events = Vec::new();
    let mut tree = None;
    if let Some(first) = steps.first() {
        for event in store
            .step_events(first.id)
            .await
            .expect("the read answers")
            .unwrap_or_default()
        {
            events.push((format!("{:?}", event.kind), event.payload.to_string()));
        }
        tree = store
            .step_trees(first.id)
            .await
            .expect("the read answers")
            .into_iter()
            .next()
            .map(|t| std::path::PathBuf::from(t.path));
    }
    Walked {
        store,
        run: run.id,
        status: run.status,
        steps,
        events,
        tree,
        _dir: dir,
    }
}

impl Walked {
    fn count(&self, kind: &str) -> usize {
        self.events.iter().filter(|(k, _)| k == kind).count()
    }
}

/// Tier 1: the engine starts a real `agy` session on a real worktree, records its turn, and ends
/// the run `done`. No tools, no check: this is the spine.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "spawns the 1.9 GB agy ACP adapter and spends subscription tokens"]
async fn a_run_walks_one_real_agy_step_to_done() {
    let walked = walk(
        "Reply with exactly the word ok, nothing else. Do not use any tools.",
        None,
    )
    .await;
    println!("events: {:#?}", walked.events);
    assert_eq!(walked.status, RunStatus::Done, "run {}", walked.run);
    assert_eq!(walked.steps.len(), 1, "one phase, one step");
    assert_eq!(walked.steps[0].model.as_deref(), Some(MODEL));
    assert!(walked.count("Prompt") >= 1, "the prompt was recorded");
    assert!(walked.count("AssistantText") >= 1, "the agent answered");
    assert!(walked.count("Done") >= 1, "the turn ended");
    let _ = walked.store;
}

/// Tier 2: the agent edits a file in the step's worktree and the phase's check command sees it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "spawns the 1.9 GB agy ACP adapter and spends subscription tokens"]
async fn a_real_agy_edit_passes_the_phases_check_command() {
    let walked = walk(
        "Create a file named hello.txt in the repository root containing the single word hello. \
         Do not change anything else.",
        Some("test -f hello.txt && grep -q hello hello.txt"),
    )
    .await;
    println!("events: {:#?}", walked.events);
    println!("tree: {:?}", walked.tree);
    assert_eq!(walked.status, RunStatus::Done, "run {}", walked.run);
    let step = &walked.steps[0];
    println!(
        "verify: {:?} exit {:?}",
        step.verify_outcome, step.verify_exit_code
    );
    assert_eq!(step.verify_exit_code, Some(0), "the check command passed");
}
