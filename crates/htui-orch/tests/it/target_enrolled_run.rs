//! MOD-47 M3 T6: an enrolled run end to end over [MemStore] and [FakeTargets]. The worker's own
//! engine claims the run (nothing drives it from another box), writes the staged run's rows
//! (`prepare`, `collect`, `run_collect`), stages every repo's run branch before it parks at
//! `collect`, and the person's box takes it over to collect through the unchanged driven path.

use chrono::Duration;
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxEdit, BoxId, COLLECT_KEY, CollectState, EnrolWorkerRequest, EnrolmentTokenId, Gate,
    GraphScope, IntegrateMode, ItemId, ItemPatch, NewEnrolmentToken, NewRepo, NewStepGraph,
    OsFamily, PREPARE_KEY, PhaseId, RepoBoxPath, RepoId, RepoPatch, Run, RunCollect, RunId,
    RunMode, RunStatus, RunStep, SnapshotCandidate, Split, StepGraphId, StepGraphPhase, StepStatus,
    TargetId, TargetKind, Vcs,
};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{
    CasOutcome, CollectBundleAccess as _, MemStore, ReadStore as _, ServerStore as _,
    WriteStore as _,
};
use htui_orch::command::{Command, CommandOutcome, Rest, collect_enabled};
use htui_orch::engine::target::{CollectReport, collect_staging_failed, prepare_refused};
use htui_orch::engine::{DeadWalks, Engine, EngineParts, FirstCandidate, SessionKey};
use htui_orch::fake::{FakeOrchestrator, FakeTargets, HostCall, ScriptedStep};
use htui_orch::isolate::Clock as _;
use htui_orch::secrets::RunSecrets;
use htui_orch::target::collect::{CollectOutcome, CollectRefusal};
use htui_orch::target::ops::StagedCollect;

/// An `Engine` over the world's store, fakes and targets as the box `$box_id`, bound to
/// `$engine` while `$body` is evaluated.
macro_rules! with_engine {
    ($world:expr, $box_id:expr, |$engine:ident| $body:expr) => {{
        let world: &World = $world;
        let orch = &world.orch;
        let box_id: BoxId = $box_id;
        let graphs = orch.graphs();
        let driver =
            |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
        let scrubber = MinimalScrubber::new([]);
        let secrets = RunSecrets::none();
        let dead_walks = DeadWalks::new();
        let app = orch
            .store
            .app_settings()
            .await
            .expect("MemStore never fails a read");
        let box_profile = orch
            .store
            .box_profile(box_id)
            .await
            .expect("MemStore never fails a read")
            .expect("the box has a row");
        let $engine = Engine::new(EngineParts {
            store: &orch.store,
            graphs: &graphs,
            isolator: &orch.isolator,
            verifier: &orch.verifier,
            clock: &orch.clock,
            selector: &FirstCandidate,
            sink: orch,
            driver: &driver,
            policy: &htui_orch::ask_policy,
            control: &htui_orch::never_cancelled,
            scrubber: &scrubber,
            secrets: &secrets,
            app,
            box_profile,
            box_id,
            owner: orch.owner(),
            dead_walks: &dead_walks,
            user: orch.user(),
            tails: htui_orch::Tails::Walk,
            tools: None,
            targets: Some(&*orch.targets),
            components: None,
        })
        .with_runnable_kinds(TargetKind::ALL);
        $body
    }};
}

/// The demo, an enrolled worker's box and target, two repos (`htui`, integrated by `push`, and
/// `docs`) and `FEAT-3` ungated, its project on the enrolled target.
struct World {
    orch: FakeOrchestrator,
    worker: BoxId,
    target: TargetId,
    target_name: String,
    push: RepoId,
    docs: RepoId,
}

impl World {
    async fn new() -> Self {
        let orch = FakeOrchestrator::demo();
        let store = &orch.store;
        store
            .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
            .await
            .expect("the seeded run is queued and cancellable");
        for attempt in [1, 2] {
            orch.script("review", attempt, ScriptedStep::review("approve", "fine"));
        }
        repoint(store, ids::HTUI_FEAT_3, |phase| phase.gate = Gate::Never).await;

        let push = RepoId::new();
        let created = store
            .create_repo(NewRepo {
                id: push,
                project_id: ids::PROJECT_HTUI,
                name: "htui".to_owned(),
                remote_url: Some("https://forge.example/o/htui.git".to_owned()),
                default_branch: Some("main".to_owned()),
                is_primary: true,
                vcs: Vcs::Git,
            })
            .await
            .expect("the demo project has no repo yet");
        let moved = store
            .update_repo(
                push,
                created.updated_at,
                RepoPatch {
                    integrate: Some(Some(IntegrateMode::Push)),
                    ..RepoPatch::default()
                },
            )
            .await
            .expect("the repo is there");
        assert!(matches!(moved, CasOutcome::Applied(_)), "{moved:?}");
        let docs = RepoId::new();
        store
            .create_repo(NewRepo {
                id: docs,
                project_id: ids::PROJECT_HTUI,
                name: "docs".to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
                is_primary: false,
                vcs: Vcs::Git,
            })
            .await
            .expect("a second repo of another name");
        let item = store
            .item(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .expect("the fixture holds the item");
        store
            .update_item(
                item.id,
                item.version,
                ItemPatch {
                    touched_paths: Some(vec!["htui:src/**".to_owned(), "docs:guide/**".to_owned()]),
                    author_id: item.created_by,
                    reason: "an enrolled run case's declared paths".to_owned(),
                    ..ItemPatch::default()
                },
            )
            .await
            .expect("the item's version is current");

        // The worker: enrolled through a token, as the enrol verb does.
        let token_hash = "a".repeat(64);
        store
            .create_enrolment_token(NewEnrolmentToken {
                id: EnrolmentTokenId::new(),
                token_hash: token_hash.clone(),
                label: "enrolled run".to_owned(),
                expires_at: orch.clock.now() + Duration::hours(1),
                created_by: orch.user(),
            })
            .await
            .expect("the token is new");
        let worker = store
            .redeem_enrolment_token(EnrolWorkerRequest {
                token_hash,
                worker_key_hash: "b".repeat(64),
                hostname: "enrolled-box".to_owned(),
                os_family: OsFamily::Linux,
                os_version: "24.04".to_owned(),
                arch: "x86_64".to_owned(),
                cpu: "x86_64".to_owned(),
                ram_mb: Some(16_384),
                gpu_present: false,
                gpu_vendor: None,
                htui_version: "0.2.0".to_owned(),
                target_name: None,
                machine_fingerprint: None,
            })
            .await
            .expect("the token redeems");
        assert!(
            store.set_target_probed(worker.target_id, orch.clock.now()),
            "the target exists"
        );
        // Its tags and agents are this box's, so an item startable here passes R-ORCH-10 there.
        let here = store
            .boxes()
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .find(|record| record.row.id == orch.box_id())
            .expect("this box is the user's")
            .row;
        let mut tags: Vec<String> = here.declared_tags.clone();
        tags.extend(here.probed_tags.iter().cloned());
        tags.sort_unstable();
        tags.dedup();
        let edited = store
            .edit_box(
                worker.box_id,
                0,
                BoxEdit {
                    declared_tags: Some(tags),
                    quirks: None,
                    executor: None,
                },
            )
            .await
            .expect("the worker's box accepts the edit");
        assert!(matches!(edited, CasOutcome::Applied(_)), "{edited:?}");
        for row in store
            .agent_boxes(orch.box_id())
            .await
            .expect("MemStore never fails a read")
        {
            store
                .upsert_agent_box(&htui_core::model::AgentBox {
                    box_id: worker.box_id,
                    ..row
                })
                .await
                .expect("the worker's box takes the row");
        }
        let project = store
            .project(ids::PROJECT_HTUI)
            .await
            .expect("MemStore never fails a read")
            .expect("htui is there");
        let set = store
            .set_project_target(
                ids::PROJECT_HTUI,
                project.updated_at,
                Some(worker.target_id),
            )
            .await
            .expect("the project's version is current");
        assert!(matches!(set, CasOutcome::Applied(_)), "{set:?}");
        Self {
            orch,
            worker: worker.box_id,
            target: worker.target_id,
            target_name: worker.target_name,
            push,
            docs,
        }
    }

    fn targets(&self) -> &FakeTargets {
        &self.orch.targets
    }

    /// The failed run's place was not given back at its end, and the run-host sweep leaves it.
    async fn assert_clone_kept(&self, run: RunId) {
        assert!(
            self.targets().released().is_empty(),
            "the run's end kept its place"
        );
        let swept = with_engine!(self, self.worker, |engine| engine
            .sweep_held_runs(&[run])
            .await
            .expect("the sweep reads the store"));
        assert!(swept.is_empty(), "the sweep kept it: {swept:?}");
        assert!(self.targets().released().is_empty());
    }

    /// `FEAT-3` enqueued on the enrolled target by this box, never by the worker.
    async fn enqueue(&self) -> RunId {
        with_engine!(self, self.orch.box_id(), |engine| Box::pin(engine.enqueue(
            ids::HTUI_FEAT_3,
            RunMode::Manual,
            None,
            None
        ))
        .await
        .expect("the enrolled target is runnable"))
    }

    /// The worker's claim of `run`, walked to its rest.
    async fn claim(&self, run: RunId) -> Rest {
        let outcome = with_engine!(self, self.worker, |engine| Box::pin(engine.claim(run))
            .await
            .expect("the worker claims the run"));
        let CommandOutcome::Started { rest, .. } = outcome else {
            panic!("`claim` answers `Started`, not {outcome:?}");
        };
        rest
    }

    /// `FEAT-3` enqueued, claimed by the worker and parked at `collect`.
    async fn parked(&self) -> RunId {
        let run = self.enqueue().await;
        let rest = self.claim(run).await;
        assert_eq!(rest.run, RunStatus::AwaitingApproval, "{rest:?}");
        run
    }

    async fn run(&self, run: RunId) -> Run {
        self.orch.run(run).await
    }

    async fn collects(&self, run: RunId) -> Vec<RunCollect> {
        self.orch
            .store
            .run_collects(run)
            .await
            .expect("MemStore never fails a read")
    }

    /// The person's side: the box takes the parked run over, requests every repo and collects.
    async fn person_collects(&self, run: RunId) -> CollectReport {
        let here = self.orch.box_id();
        assert!(
            self.orch
                .store
                .hand_over_collect(run, here)
                .await
                .expect("the hand-over is answered"),
            "the parked enrolled run is handed over"
        );
        with_engine!(self, here, |engine| {
            engine
                .request_collect(run, &[], self.orch.user())
                .await
                .expect("the run waits at collect");
            Box::pin(engine.collect_run(run))
                .await
                .expect("the collecting box collects")
        })
    }
}

fn stage_of(steps: &[RunStep], key: &str) -> Option<RunStep> {
    steps.iter().find(|step| step.is_stage(key)).cloned()
}

/// Repoints `item` at a clone of its graph whose phases `mutate` has edited.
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
            scope: GraphScope::Project(row.project_id),
            name: format!("{}-enrolled-run-{id}", row.key),
            description: "an enrolled run case's edit of the live graph".to_owned(),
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
                reason: "an enrolled run case's edit of the live graph".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");
}

/// An item on an enrolled target is queued for the worker's own box: nobody drives it, and a repo
/// the worker has no checkout of does not refuse it.
#[tokio::test]
async fn an_item_on_an_enrolled_target_is_queued_for_the_worker() {
    let world = World::new().await;
    let run = world.enqueue().await;
    let row = world.run(run).await;
    assert_eq!(row.status, RunStatus::Queued);
    assert_eq!(row.executing_box_id, None, "nothing drives it");
    assert_eq!(row.target_box_id, world.worker);
    assert_eq!(row.target_id, Some(world.target));
    assert!(world.collects(run).await.is_empty());
}

/// The worker's claim writes the staged run's rows, walks the graph and parks at `collect`; every
/// repo is staged once.
#[tokio::test]
async fn the_worker_prepares_walks_stages_and_parks_at_collect() {
    let world = World::new().await;
    let run = world.parked().await;
    let row = world.run(run).await;
    assert_eq!(row.status, RunStatus::AwaitingApproval);
    assert_eq!(
        row.executing_box_id,
        Some(world.worker),
        "the worker holds it"
    );
    assert!(!row.is_driven(), "no other box drives it yet");

    let steps = world.orch.steps(run).await;
    assert_eq!(
        stage_of(&steps, PREPARE_KEY).map(|step| step.status),
        Some(StepStatus::Done)
    );
    assert_eq!(
        stage_of(&steps, COLLECT_KEY).map(|step| step.status),
        Some(StepStatus::AwaitingApproval)
    );
    assert!(
        steps.iter().any(|step| step.position >= 0),
        "the graph's steps ran: {steps:?}"
    );
    let rows = world.collects(run).await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(
        rows.iter().all(|row| row.state == CollectState::Waiting),
        "{rows:?}"
    );

    let mut staged: Vec<RepoId> = world
        .targets()
        .stage_calls()
        .into_iter()
        .map(|(target, req)| {
            assert_eq!(target, world.target);
            assert_eq!(req.run, run);
            req.repo
        })
        .collect();
    staged.sort_unstable();
    let mut both = vec![world.push, world.docs];
    both.sort_unstable();
    assert_eq!(staged, both, "each repo is staged once");
}

/// The worker's own checkout of a repo (the source of its clones) is not overwritten by the
/// clone's registration, and a repo with no checkout there gets none.
#[tokio::test]
async fn prepare_leaves_the_workers_own_checkout_rows_alone() {
    let world = World::new().await;
    let own = RepoBoxPath {
        repo_id: world.push,
        box_id: world.worker,
        local_path: "/home/worker/src/htui".to_owned(),
        updated_at: world.orch.clock.now(),
    };
    world
        .orch
        .store
        .upsert_repo_box_path(&own)
        .await
        .expect("both ids name rows");
    let run = world.parked().await;
    let mut after = Vec::new();
    for repo in [world.push, world.docs] {
        after.extend(
            world
                .orch
                .store
                .repo_box_paths(repo)
                .await
                .expect("MemStore never fails a read")
                .into_iter()
                .filter(|row| row.box_id == world.worker),
        );
    }
    assert_eq!(after, vec![own], "only the worker's own row, unchanged");
    assert_eq!(world.collects(run).await.len(), 2);
}

/// `Nothing` for every repo still parks the run; the person's collect settles every row
/// `nothing` and ends the run `done` through the driven path.
#[tokio::test]
async fn nothing_staged_still_parks_and_the_persons_collect_ends_the_run() {
    let world = World::new().await;
    world.targets().script_staged(StagedCollect::Nothing);
    world.targets().script_staged(StagedCollect::Nothing);
    let run = world.parked().await;
    let rows = world.collects(run).await;
    assert!(
        rows.iter().all(|row| row.state == CollectState::Waiting),
        "{rows:?}"
    );
    for repo in [world.push, world.docs] {
        world
            .targets()
            .script_collect(repo, CollectOutcome::Nothing);
    }
    let report = world.person_collects(run).await;
    assert_eq!(report.rest.run, RunStatus::Done);
    assert!(
        report
            .repos
            .iter()
            .all(|row| row.state == CollectState::Nothing),
        "{report:?}"
    );
    assert_eq!(world.run(run).await.status, RunStatus::Done);
}

/// A permanent staging refusal fails the run with its sentence, before the run parks: the rows
/// never reached `waiting`, nothing is retried, and the clone is kept (F2).
#[tokio::test]
async fn a_staging_refusal_fails_the_run_before_it_parks() {
    let world = World::new().await;
    let refusal = CollectRefusal::BundleTooLarge { size: 9, cap: 4 };
    let sentence = refusal.to_string();
    world.targets().script_staging_refusal(refusal);
    let run = world.enqueue().await;
    let rest = world.claim(run).await;
    assert_eq!(rest.run, RunStatus::Failed, "{rest:?}");
    let failure = world.run(run).await.failure.expect("a failed run says why");
    let staged = world.targets().stage_calls();
    assert_eq!(staged.len(), 1, "the first refusal ends staging");
    let name = if staged[0].1.repo == world.push {
        "htui"
    } else {
        "docs"
    };
    assert_eq!(failure, collect_staging_failed(name, &sentence));
    let rows = world.collects(run).await;
    assert!(
        rows.iter().all(|row| row.state == CollectState::Prepared),
        "{rows:?}"
    );
    let collect = stage_of(&world.orch.steps(run).await, COLLECT_KEY).expect("the collect row");
    assert_ne!(collect.status, StepStatus::AwaitingApproval);
    world.assert_clone_kept(run).await;
}

/// A staging failure that clears on a retry (a short outage) does not fail the run: it parks
/// at `collect` as if nothing had happened, after a pause between the attempts.
#[tokio::test(start_paused = true)]
async fn a_transient_staging_failure_clears_on_retry_and_the_run_parks() {
    let world = World::new().await;
    world.targets().refuse_staging("the store is unreachable");
    world.targets().refuse_staging("the store is unreachable");
    let started = tokio::time::Instant::now();
    let run = world.enqueue().await;
    let rest = world.claim(run).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "{rest:?}");
    // Two refusals, then the first repo answers and the second repo is staged once.
    assert_eq!(world.targets().stage_calls().len(), 4);
    assert!(
        started.elapsed() >= std::time::Duration::from_secs(24),
        "the retries paused: {:?}",
        started.elapsed()
    );
    let rows = world.collects(run).await;
    assert!(
        rows.iter().all(|row| row.state == CollectState::Waiting),
        "{rows:?}"
    );
    assert!(world.targets().released().is_empty());
}

/// A transient failure that never clears fails the run after five attempts, over about two
/// minutes, and keeps the clone: the run's end and the run-host sweep both leave it.
#[tokio::test(start_paused = true)]
async fn a_staging_failure_that_never_clears_fails_the_run_and_keeps_the_clone() {
    let world = World::new().await;
    for _ in 0..5 {
        world.targets().refuse_staging("the store is unreachable");
    }
    let started = tokio::time::Instant::now();
    let run = world.enqueue().await;
    let rest = world.claim(run).await;
    assert_eq!(rest.run, RunStatus::Failed, "{rest:?}");
    assert_eq!(world.targets().stage_calls().len(), 5, "five attempts");
    assert!(started.elapsed() >= std::time::Duration::from_secs(120));
    let failure = world.run(run).await.failure.expect("a failed run says why");
    assert!(failure.contains("the store is unreachable"), "{failure}");
    world.assert_clone_kept(run).await;
}

/// After the hand-over the collecting box drives the run: request and collect end it `done`
/// with the commits on the collect row and the landing record, and the worker has nothing
/// pending.
#[tokio::test]
async fn after_the_hand_over_the_collecting_box_ends_the_run_done() {
    let world = World::new().await;
    let run = world.parked().await;
    let here = world.orch.box_id();
    assert!(
        world
            .orch
            .store
            .hand_over_collect(run, here)
            .await
            .expect("the hand-over is answered")
    );
    assert!(
        world.run(run).await.is_driven(),
        "the collecting box drives it now"
    );
    let report = with_engine!(&world, here, |engine| {
        engine
            .request_collect(run, &[], world.orch.user())
            .await
            .expect("the run waits at collect");
        Box::pin(engine.collect_run(run))
            .await
            .expect("the collecting box collects")
    });
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(world.run(run).await.status, RunStatus::Done);
    assert!(
        world
            .orch
            .store
            .pending_collects(world.worker)
            .await
            .expect("MemStore never fails a read")
            .is_empty(),
        "the worker has no collect to run"
    );
    let collect = stage_of(&world.orch.steps(run).await, COLLECT_KEY).expect("the collect row");
    assert_eq!(collect.status, StepStatus::Done);
    let commits = world
        .orch
        .store
        .step_commits(collect.id)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(commits.len(), 2, "{commits:?}");
    let records = world
        .orch
        .store
        .integrations(run)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(
        records
            .iter()
            .map(|record| (record.repo_id, record.mode))
            .collect::<Vec<_>>(),
        [(world.push, IntegrateMode::Push)],
        "a landing record for the push repo only"
    );
}

/// The parked enrolled run reads as collectable before the hand-over; a local run does not.
#[tokio::test]
async fn collect_is_enabled_for_a_parked_enrolled_run_and_not_for_a_local_one() {
    let world = World::new().await;
    let run = world.parked().await;
    let row = world.run(run).await;
    let steps = world.orch.steps(run).await;
    collect_enabled(&row, &steps).expect("the parked enrolled run can be collected");

    let local = world.run(ids::RUN_2).await;
    let local_steps = world.orch.steps(ids::RUN_2).await;
    assert!(collect_enabled(&local, &local_steps).is_err());
}

/// A refused open fails the run at prepare with the reach sentence and writes no `run_collect` row.
#[tokio::test]
async fn a_refused_prepare_fails_the_run_with_no_collect_row() {
    let world = World::new().await;
    world
        .targets()
        .refuse_open("no source for the repo on this box");
    let run = world.enqueue().await;
    let rest = world.claim(run).await;
    assert_eq!(rest.run, RunStatus::Failed, "{rest:?}");
    assert_eq!(
        world.run(run).await.failure,
        Some(prepare_refused(
            &world.target_name,
            "no source for the repo on this box"
        ))
    );
    assert!(world.collects(run).await.is_empty());
    assert_eq!(world.targets().released(), [run], "the place is given back");
}

/// Cancelling the parked enrolled run gives its place back once.
#[tokio::test]
async fn cancelling_the_parked_run_releases_its_place() {
    let world = World::new().await;
    let run = world.parked().await;
    let outcome = with_engine!(&world, world.worker, |engine| Box::pin(
        engine.dispatch(Command::CancelRun { run })
    )
    .await
    .expect("a parked run is cancellable"));
    assert!(
        matches!(outcome, CommandOutcome::Cancelled { .. }),
        "{outcome:?}"
    );
    assert_eq!(world.run(run).await.status, RunStatus::Cancelled);
    assert_eq!(world.targets().released(), [run]);
    assert!(
        world
            .targets()
            .lifecycle()
            .iter()
            .any(|call| matches!(call, HostCall::Open { .. })),
        "its place was opened"
    );
}

/// A local run is untouched: no stage row, no staging call.
#[tokio::test]
async fn a_local_run_stages_nothing() {
    let world = World::new().await;
    let project = world
        .orch
        .store
        .project(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read")
        .expect("htui is there");
    let local = world
        .orch
        .store
        .box_target(world.orch.box_id())
        .await
        .expect("this box has a local target");
    world
        .orch
        .store
        .set_project_target(ids::PROJECT_HTUI, project.updated_at, Some(local.id))
        .await
        .expect("the project's version is current");
    let run = world.enqueue().await;
    let outcome = with_engine!(&world, world.orch.box_id(), |engine| Box::pin(
        engine.claim(run)
    )
    .await
    .expect("the local run is claimed"));
    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("started");
    };
    assert_eq!(rest.run, RunStatus::Done, "{rest:?}");
    let steps = world.orch.steps(run).await;
    assert!(stage_of(&steps, PREPARE_KEY).is_none() && stage_of(&steps, COLLECT_KEY).is_none());
    assert!(world.targets().stage_calls().is_empty());
    assert!(world.collects(run).await.is_empty());
}
