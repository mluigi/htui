//! MOD-117 M3 T4a: the engine's component step (plan D9). A run whose project uses components
//! brings them up through the engine's `ComponentOps` before its first session, once per walk's
//! `RunSecrets`; a driven run with components is refused at prepare, before its target opens; an
//! `AcceptArtifact` whose components cannot start is refused before it writes anything.
//!
//! Every case runs over [`FakeOrchestrator::demo`] with a `postgres` component `db` added to
//! workspace `platform` (projects `htui` and `agy`), and `FEAT-3` of `htui` started there.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use htui_agent::driver::DriverCaps;
use htui_agent::fake::FakeDriver;
use htui_core::fixtures::ids;
use htui_core::model::{
    Activation, Attachment, BindingChange, BindingKey, ComponentId, ComponentPort, EnvValue,
    GraphScope, ItemId, ItemPatch, McpServerId, McpTransport, NewComponent, NewMcpServer,
    NewStepGraph, PhaseId, ProjectId, ProjectPatch, ProjectUse, RunId, RunMode, RunStatus,
    SnapshotCandidate, Split, StepGraphId, StepGraphPhase, StepRole, StepStatus, TargetKind,
    WorkspaceBoxPath,
};
use htui_core::secret::SecretError;
use htui_core::secret::fake::{FakeSecretProvider, FakeSecretSource};
use htui_core::secret::{INFISICAL, SecretScope};
use htui_core::store::{
    ComponentKindStore as _, ComponentStore as _, ReadStore as _, WriteStore as _,
};
use htui_orch::command::{Command, CommandOutcome, EngineError, GateAnswer, Rest};
use htui_orch::components::{
    BringUp, BringUpError, ComponentOps, ComponentsUp, components_failed, components_not_on_target,
    no_component_ops,
};
use htui_orch::engine::{DeadWalks, Engine, EngineParts, FirstCandidate, Resume, SessionKey};
use htui_orch::fake::{FakeComponentOps, FakeOrchestrator, FakeToolHost, HostCall, StepEnvSeen};
use htui_orch::isolate::Clock as _;
use htui_orch::secrets::{ComponentLayer, FOREIGN_PROJECT, RunSecrets};
use htui_orch::target::ops::OpsFuture;

/// An `Engine` over `$orch`'s parts with `$secrets` as its secrets and scrubber, `$components`
/// as its component operations and `$driver` as its driver, bound to `$engine` while `$body` is
/// evaluated: `fake_parts`' shape with the case's own secrets, so one `RunSecrets` can outlive a
/// walk.
macro_rules! with_engine {
    ($orch:expr, $secrets:expr, $components:expr, $driver:expr, |$engine:ident| $body:expr) => {{
        let orch: &FakeOrchestrator = $orch;
        let graphs = orch.graphs();
        let dead_walks = DeadWalks::new();
        let app = orch
            .store
            .app_settings()
            .await
            .expect("MemStore never fails a read");
        let box_profile = orch
            .store
            .box_profile(orch.box_id())
            .await
            .expect("MemStore never fails a read")
            .expect("the demo fixture seeds this box");
        let $engine = Engine::new(EngineParts {
            store: &orch.store,
            graphs: &graphs,
            isolator: &orch.isolator,
            verifier: &orch.verifier,
            clock: &orch.clock,
            selector: &FirstCandidate,
            sink: orch,
            driver: $driver,
            policy: orch.policy_for(),
            control: orch.control_for(),
            scrubber: $secrets,
            secrets: $secrets,
            app,
            box_profile,
            box_id: orch.box_id(),
            owner: orch.owner(),
            dead_walks: &dead_walks,
            user: orch.user(),
            tails: htui_orch::Tails::Walk,
            tools: None,
            targets: orch.target_ops(),
            components: $components,
        });
        $body
    }};
}

/// `DATABASE_URL`, the var the fake answers in every layer.
const DATABASE_URL: &str = "postgres://htui@127.0.0.1:5432/htui";

/// The fake's layer: `DATABASE_URL` and the password `PGPASSWORD`.
fn answering() -> Arc<FakeComponentOps> {
    Arc::new(FakeComponentOps::answering(
        BTreeMap::from([("DATABASE_URL".to_owned(), DATABASE_URL.to_owned())]),
        BTreeMap::from([(
            "PGPASSWORD".to_owned(),
            "0123456789abcdef0123456789abcdef".to_owned(),
        )]),
    ))
}

/// The demo harness with `FEAT-3` free to start (the seeded queued run cancelled) and `ops` lent.
async fn harness(ops: Arc<FakeComponentOps>) -> FakeOrchestrator {
    let orch = FakeOrchestrator::demo().with_component_ops(ops);
    orch.store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
        .await
        .expect("the seeded run is queued and cancellable");
    orch
}

/// Adds the `postgres` component `name` to workspace `platform` (of `project`, when given), on
/// the kind's host ports plus `shift`.
async fn add_postgres(
    orch: &FakeOrchestrator,
    name: &str,
    project: Option<ProjectId>,
    shift: u16,
) -> ComponentId {
    let kind = orch
        .store
        .component_kinds()
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|kind| kind.slug == "postgres")
        .expect("the bundled catalogue holds postgres");
    let container = kind.spec.containers[0].clone();
    let component = orch
        .store
        .add_component(NewComponent {
            id: ComponentId::new(),
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_id: project,
            name: name.to_owned(),
            kind_id: kind.id,
            version: kind.spec.default_version.clone(),
            containers: vec![container.key.clone()],
            services: kind
                .spec
                .services
                .as_ref()
                .map(|services| services.defaults.clone())
                .unwrap_or_default(),
            ports: container
                .ports
                .iter()
                .map(|port| ComponentPort {
                    container: container.key.clone(),
                    port: port.name.clone(),
                    host: port.host + shift,
                })
                .collect(),
        })
        .await
        .expect("the component is new");
    component.id
}

/// `db`, the workspace's `postgres`.
async fn add_db(orch: &FakeOrchestrator) -> ComponentId {
    add_postgres(orch, "db", None, 0).await
}

/// `StartRun` on `item` in workspace `platform` (`None`: no workspace).
async fn start_in(
    orch: &FakeOrchestrator,
    item: ItemId,
    workspace: Option<htui_core::model::WorkspaceId>,
) -> Result<CommandOutcome, EngineError> {
    orch.dispatch(Command::StartRun {
        item,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace,
        on: None,
    })
    .await
}

/// [`start_in`] `platform` on `FEAT-3`, which must answer `Started`.
async fn started(orch: &FakeOrchestrator) -> (RunId, Rest) {
    match start_in(orch, ids::HTUI_FEAT_3, Some(ids::WORKSPACE_PLATFORM))
        .await
        .expect("the run starts")
    {
        CommandOutcome::Started { run, rest } => (run, rest),
        other => panic!("`StartRun` answers `Started`, not {other:?}"),
    }
}

/// Agent steps the walk started (not htui's stage rows).
async fn agent_steps(orch: &FakeOrchestrator, run: RunId) -> usize {
    orch.steps(run)
        .await
        .iter()
        .filter(|step| step.role != StepRole::Stage)
        .count()
}

/// Binds `project` to a secret scope: a member whose env goes through the secret layer.
async fn bind(orch: &FakeOrchestrator, project: ProjectId) {
    let row = orch
        .store
        .project(project)
        .await
        .expect("MemStore never fails a read")
        .expect("the project is there");
    orch.store
        .update_project(
            project,
            row.updated_at,
            ProjectPatch {
                secret: Some(Some(
                    SecretScope::parse(r#"{"project_id":"p1","environment":"dev","path":"/app"}"#)
                        .expect("a valid scope"),
                )),
                ..ProjectPatch::default()
            },
        )
        .await
        .expect("the project's version is current");
}

/// The parked `FEAT-3` run written back to `running` over its parked gate row: a walk that died
/// between parking the step and parking the run (V20), which a resumed walk walks again.
async fn unparked(orch: &FakeOrchestrator, run: RunId) {
    assert!(
        orch.store
            .transition_run(
                run,
                RunStatus::AwaitingApproval,
                RunStatus::Running,
                orch.clock.now()
            )
            .await
            .expect("MemStore never fails a read"),
        "the run was parked"
    );
}

/// D9 (2): a run started without a workspace starts nothing, and walks.
#[tokio::test]
async fn a_run_without_a_workspace_starts_nothing() {
    let ops = answering();
    let orch = harness(Arc::clone(&ops)).await;
    add_db(&orch).await;

    let outcome = start_in(&orch, ids::HTUI_FEAT_3, None)
        .await
        .expect("the run starts");
    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("`Started`, not {outcome:?}");
    };
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    assert!(ops.calls().is_empty(), "nothing was brought up");
}

/// D9 (4): a project of the workspace that uses no component starts nothing, and walks; so does
/// a run whose project uses none while another member does.
#[tokio::test]
async fn a_project_without_components_starts_nothing_and_walks() {
    let ops = answering();
    let orch = harness(Arc::clone(&ops)).await;

    let (run, rest) = started(&orch).await;
    assert_eq!(
        rest.run,
        RunStatus::AwaitingApproval,
        "the walk parks at its gate"
    );
    assert_eq!(agent_steps(&orch, run).await, 1);
    assert!(ops.calls().is_empty());

    // `db` belongs to `agy` alone: `htui` uses nothing.
    let orch = harness(Arc::clone(&ops)).await;
    add_postgres(&orch, "db", Some(ids::PROJECT_AGY), 0).await;
    let (_, rest) = started(&orch).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    assert!(ops.calls().is_empty());
}

/// A [`ComponentOps`] that logs each bring-up into the case's log before the fake answers it.
#[derive(Debug)]
struct Logged {
    inner: Arc<FakeComponentOps>,
    log: Arc<Mutex<Vec<&'static str>>>,
}

impl ComponentOps for Logged {
    fn bring_up<'a>(
        &'a self,
        req: &'a BringUp<'a>,
    ) -> OpsFuture<'a, Result<ComponentsUp, BringUpError>> {
        self.log
            .lock()
            .expect("no panic holds the log")
            .push("bring_up");
        self.inner.bring_up(req)
    }
}

/// D9 call site 1: the walk's top brings up the project's instances, in one call, before the
/// driver starts its first session.
#[tokio::test]
async fn a_run_brings_up_its_projects_instances_before_its_first_session() {
    let ops = answering();
    let orch = harness(Arc::clone(&ops)).await;
    add_db(&orch).await;
    let log = Arc::new(Mutex::new(Vec::new()));
    let logged = Logged {
        inner: Arc::clone(&ops),
        log: Arc::clone(&log),
    };
    let secrets = RunSecrets::none();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| {
        log.lock().expect("no panic holds the log").push("session");
        orch.driver_for_key(key)
    };

    let outcome = with_engine!(&orch, &secrets, Some(&logged), &driver, |engine| {
        engine
            .dispatch(Command::StartRun {
                item: ids::HTUI_FEAT_3,
                mode: RunMode::Manual,
                repo_scope: None,
                workspace: Some(ids::WORKSPACE_PLATFORM),
                on: None,
            })
            .await
            .expect("the run starts")
    });
    let CommandOutcome::Started { run, rest } = outcome else {
        panic!("`Started`, not {outcome:?}");
    };
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    assert_eq!(
        ops.calls(),
        [(run, ids::PROJECT_HTUI, vec!["db".to_owned()])],
        "one bring-up of `db`"
    );
    assert_eq!(
        log.lock().expect("no panic holds the log").first(),
        Some(&"bring_up"),
        "before the first session: {log:?}"
    );
    assert!(secrets.components_bound());
    assert_eq!(
        secrets
            .component_env()
            .as_map()
            .get("DATABASE_URL")
            .map(String::as_str),
        Some(DATABASE_URL),
        "the layer is bound for the walk's steps"
    );
}

/// D2: a project whose use of a workspace component is `Unused` does not start it.
#[tokio::test]
async fn an_unused_component_is_not_started() {
    let ops = answering();
    let orch = harness(Arc::clone(&ops)).await;
    let db = add_db(&orch).await;
    orch.store
        .set_component_use(db, ids::PROJECT_HTUI, ProjectUse::Unused)
        .await
        .expect("htui is a member");

    let (_, rest) = started(&orch).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "the run walks");
    assert!(ops.calls().is_empty());
}

/// D2: a project with its own instance starts that instance (`db-agy` for `agy`), never the
/// workspace's.
#[tokio::test]
async fn an_own_instance_is_started_instead_of_the_workspaces() {
    let ops = answering();
    let orch = harness(Arc::clone(&ops)).await;
    let db = add_db(&orch).await;
    let ports = orch
        .store
        .workspace_components(ids::WORKSPACE_PLATFORM)
        .await
        .expect("MemStore never fails a read")
        .components
        .into_iter()
        .find(|component| component.id == db)
        .expect("db is there")
        .ports
        .into_iter()
        .map(|port| ComponentPort {
            host: port.host + 100,
            ..port
        })
        .collect();
    orch.store
        .set_component_use(db, ids::PROJECT_AGY, ProjectUse::Own(ports))
        .await
        .expect("agy is a member");

    let outcome = start_in(&orch, ids::AGY_FEAT_1, Some(ids::WORKSPACE_PLATFORM))
        .await
        .expect("the run starts");
    let CommandOutcome::Started { run, .. } = outcome else {
        panic!("`Started`, not {outcome:?}");
    };
    assert_eq!(
        ops.calls(),
        [(run, ids::PROJECT_AGY, vec!["db-agy".to_owned()])]
    );
}

/// D9: the request carries the bound members using the run's instances (their folders hold the
/// password copies) and this box's folder row, never another box's.
#[tokio::test]
async fn bring_up_gets_the_bound_members_and_this_boxs_folder_row() {
    let ops = answering();
    let orch = harness(Arc::clone(&ops)).await;
    add_db(&orch).await;
    bind(&orch, ids::PROJECT_AGY).await;
    let (other_box, _) = orch.driven().await;
    for (box_id, folder) in [
        (other_box, "/elsewhere/platform"),
        (ids::BOX, "/here/platform"),
    ] {
        orch.store
            .upsert_workspace_box_path(&WorkspaceBoxPath {
                workspace_id: ids::WORKSPACE_PLATFORM,
                box_id,
                folder_path: folder.to_owned(),
                updated_at: orch.clock.now(),
            })
            .await
            .expect("both ids name rows");
    }

    started(&orch).await;
    let lent = ops.lent();
    assert_eq!(lent.len(), 1, "{lent:?}");
    let (members, folder_row) = &lent[0];
    assert_eq!(
        members,
        &[ids::PROJECT_AGY],
        "htui is unbound; agy is bound and uses db"
    );
    let folder_row = folder_row.as_ref().expect("this box has a folder row");
    assert_eq!(folder_row.box_id, ids::BOX);
    assert_eq!(folder_row.folder_path, "/here/platform");
}

/// D9 (9): a refused bring-up fails the run with the refusal's sentence; no session starts.
#[tokio::test]
async fn a_refusal_fails_the_run_with_its_sentence() {
    let ops = Arc::new(FakeComponentOps::refusing("db did not come up: unhealthy"));
    let orch = harness(Arc::clone(&ops)).await;
    add_db(&orch).await;

    let (run, rest) = started(&orch).await;
    assert_eq!(rest.run, RunStatus::Failed);
    let row = orch.run(run).await;
    assert_eq!(row.status, RunStatus::Failed);
    assert_eq!(
        row.failure.as_deref(),
        Some(components_failed("db did not come up: unhealthy").as_str())
    );
    assert!(
        row.failure
            .as_deref()
            .is_some_and(|failure| failure.contains("components could not start: ")),
        "{row:?}"
    );
    assert_eq!(agent_steps(&orch, run).await, 0, "no session started");
    assert_eq!(ops.calls().len(), 1);
}

/// D9 (1): one bring-up per walk's `RunSecrets`: a walk over the same object does not call
/// again, a resumed walk with fresh parts does.
#[tokio::test]
async fn one_bring_up_per_secrets_object() {
    let ops = answering();
    let orch = harness(Arc::clone(&ops)).await;
    add_db(&orch).await;
    let secrets = RunSecrets::none();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);

    let run = with_engine!(&orch, &secrets, orch.component_ops(), &driver, |engine| {
        let outcome = engine
            .dispatch(Command::StartRun {
                item: ids::HTUI_FEAT_3,
                mode: RunMode::Manual,
                repo_scope: None,
                workspace: Some(ids::WORKSPACE_PLATFORM),
                on: None,
            })
            .await
            .expect("the run starts");
        let CommandOutcome::Started { run, .. } = outcome else {
            panic!("`Started`, not {outcome:?}");
        };
        unparked(&orch, run).await;
        let resumed = engine.resume(run).await.expect("the run resumes");
        assert!(matches!(resumed, Resume::Walked(_)), "{resumed:?}");
        run
    });
    assert_eq!(ops.calls().len(), 1, "the same secrets: one bring-up");

    unparked(&orch, run).await;
    let resumed = orch.resume(run).await.expect("the run resumes");
    assert!(matches!(resumed, Resume::Walked(_)), "{resumed:?}");
    assert_eq!(
        ops.calls().len(),
        2,
        "fresh parts bring the components up again"
    );
}

/// D9 call site 1 on a resumed walk: a refusal at the walk's top fails the run and settles what
/// the earlier walk left: its gate row is cancelled and no step is left `running`.
#[tokio::test]
async fn a_walk_top_failure_on_a_resumed_walk_cleans_up() {
    let orch = harness(answering()).await;
    add_db(&orch).await;
    let (run, rest) = started(&orch).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    unparked(&orch, run).await;

    let refusing = Arc::new(FakeComponentOps::script(Err(BringUpError::Refused(
        "port 5432 of db is in use on this box".to_owned(),
    ))));
    let restarted = orch.restarted().with_component_ops(Arc::clone(&refusing));
    let resumed = restarted.resume(run).await.expect("the walk rests");
    let Resume::Walked(rest) = resumed else {
        panic!("`Walked`, not {resumed:?}");
    };
    assert_eq!(rest.run, RunStatus::Failed);
    assert_eq!(refusing.calls().len(), 1);
    let row = restarted.run(run).await;
    assert_eq!(
        row.failure.as_deref(),
        Some(components_failed("port 5432 of db is in use on this box").as_str())
    );
    let steps = restarted.steps(run).await;
    let gate = steps
        .iter()
        .find(|step| step.role != StepRole::Stage)
        .expect("the gate row");
    assert_eq!(gate.status, StepStatus::Cancelled, "{steps:?}");
    assert!(
        steps.iter().all(|step| step.status != StepStatus::Running),
        "{steps:?}"
    );
}

/// The parked `FEAT-3` run's gate row, answered `Approved` on `orch`: the walk it continues
/// starts at the walk's top, where the components come up.
async fn approve_gate(orch: &FakeOrchestrator, run: RunId) -> Result<CommandOutcome, EngineError> {
    let gate = orch
        .steps(run)
        .await
        .into_iter()
        .find(|step| step.role != StepRole::Stage)
        .expect("the parked gate row")
        .id;
    orch.dispatch(Command::AnswerGate {
        run,
        step: gate,
        answer: GateAnswer::Approved,
    })
    .await
}

/// R-D2: a bring-up that finds something out of reach (the docker daemon, the keyring) does not
/// end the run: the walk answers `ComponentsUnavailable` (the runtime backs off and resumes it),
/// the run stays `running`, no row is cancelled and nothing is cleaned up; the next walk brings
/// the components up and walks on.
#[tokio::test]
async fn an_unavailable_bring_up_leaves_the_run_running() {
    let orch = harness(answering()).await;
    add_db(&orch).await;
    let (run, rest) = started(&orch).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);

    let unavailable = Arc::new(FakeComponentOps::unavailable(
        "the docker daemon is not reachable",
    ));
    let restarted = orch
        .restarted()
        .with_component_ops(Arc::clone(&unavailable));
    let answered = approve_gate(&restarted, run).await;
    let Err(EngineError::ComponentsUnavailable {
        run: refused_run,
        reason,
    }) = &answered
    else {
        panic!("`ComponentsUnavailable`, not {answered:?}");
    };
    assert_eq!(*refused_run, run);
    assert_eq!(
        reason,
        &components_failed("the docker daemon is not reachable")
    );
    assert_eq!(unavailable.calls().len(), 1);
    let row = restarted.run(run).await;
    assert_eq!(row.status, RunStatus::Running, "{row:?}");
    assert_eq!(row.failure, None);
    let steps = restarted.steps(run).await;
    assert!(
        steps
            .iter()
            .all(|step| step.status != StepStatus::Cancelled),
        "no row cancelled: {steps:?}"
    );
    assert_eq!(restarted.isolator.cleanups(), 0, "nothing cleaned up");

    let ops = answering();
    let again = orch.restarted().with_component_ops(Arc::clone(&ops));
    let resumed = again.resume(run).await.expect("the run resumes");
    let Resume::Walked(rest) = resumed else {
        panic!("`Walked`, not {resumed:?}");
    };
    assert_ne!(rest.run, RunStatus::Failed, "{rest:?}");
    assert_eq!(ops.calls().len(), 1, "the next walk brought them up");
    assert!(
        agent_steps(&again, run).await >= 2,
        "the walk went on past the gate"
    );
}

/// R-D2: a refused bring-up at the same place still fails the run and cleans it up.
#[tokio::test]
async fn a_refused_bring_up_still_fails_the_run() {
    let orch = harness(answering()).await;
    add_db(&orch).await;
    let (run, _) = started(&orch).await;

    let refusing = Arc::new(FakeComponentOps::script(Err(BringUpError::Refused(
        "db did not come up: unhealthy".to_owned(),
    ))));
    let restarted = orch.restarted().with_component_ops(Arc::clone(&refusing));
    approve_gate(&restarted, run)
        .await
        .expect("the refusal is the run's, not the answer's");
    let row = restarted.run(run).await;
    assert_eq!(row.status, RunStatus::Failed);
    assert_eq!(
        row.failure.as_deref(),
        Some(components_failed("db did not come up: unhealthy").as_str())
    );
    assert_eq!(
        restarted.isolator.cleanups(),
        1,
        "the failed run is cleaned up"
    );
    assert_eq!(refusing.calls().len(), 1);
}

/// D9 (5): a run with components on an engine without component operations (`--demo`) is
/// refused with `no_component_ops`.
#[tokio::test]
async fn an_engine_without_component_ops_refuses_a_run_with_components() {
    let orch = FakeOrchestrator::demo();
    orch.store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
        .await
        .expect("the seeded run is queued and cancellable");
    add_db(&orch).await;

    let (run, rest) = started(&orch).await;
    assert_eq!(rest.run, RunStatus::Failed);
    assert_eq!(
        orch.run(run).await.failure.as_deref(),
        Some(no_component_ops().as_str())
    );
    assert_eq!(agent_steps(&orch, run).await, 0);
}

/// `FEAT-3` enqueued in `platform` on the driven `docker` target, then claimed and walked.
async fn driven_run(orch: &FakeOrchestrator) -> (RunId, Rest) {
    let (_, target) = orch.driven().await;
    let row = orch
        .store
        .project(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read")
        .expect("htui is there");
    orch.store
        .set_project_target(ids::PROJECT_HTUI, row.updated_at, Some(target))
        .await
        .expect("the project's version is current");
    let secrets = RunSecrets::none();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let run = with_engine!(orch, &secrets, orch.component_ops(), &driver, |engine| {
        Box::pin(engine.with_runnable_kinds(TargetKind::ALL).enqueue(
            ids::HTUI_FEAT_3,
            RunMode::Manual,
            None,
            Some(ids::WORKSPACE_PLATFORM),
        ))
        .await
        .expect("the run is enqueued")
    });
    match orch.claim(run).await.expect("the claim walks") {
        CommandOutcome::Started { run, rest } => (run, rest),
        other => panic!("`Started`, not {other:?}"),
    }
}

/// D9 call site 2: a driven run whose project has components is refused at prepare, before its
/// target opens or anything is seeded; nothing is brought up.
#[tokio::test]
async fn a_driven_docker_run_with_components_is_refused_before_open() {
    let ops = answering();
    let orch = harness(Arc::clone(&ops)).await;
    add_db(&orch).await;

    let (run, rest) = driven_run(&orch).await;
    assert_eq!(rest.run, RunStatus::Failed);
    let refusal = components_not_on_target(TargetKind::Docker);
    let steps = orch.steps(run).await;
    let prepare = steps
        .iter()
        .find(|step| step.node_key.as_deref() == Some(htui_core::model::PREPARE_KEY))
        .expect("the prepare row");
    assert_eq!(prepare.status, StepStatus::Failed);
    assert_eq!(prepare.gate_note.as_deref(), Some(refusal.as_str()));
    assert_eq!(
        orch.run(run).await.failure.as_deref(),
        Some(refusal.as_str())
    );
    assert!(
        !orch
            .targets
            .lifecycle()
            .iter()
            .any(|call| matches!(call, HostCall::Open { .. })),
        "the target never opened"
    );
    assert!(orch.targets.calls().is_empty(), "nothing was seeded");
    assert!(ops.calls().is_empty());
}

/// D9: a driven run whose project has no component walks as before.
#[tokio::test]
async fn a_driven_run_without_components_walks() {
    let ops = answering();
    let orch = harness(Arc::clone(&ops)).await;

    let (run, rest) = driven_run(&orch).await;
    assert_ne!(rest.run, RunStatus::Failed, "{rest:?}");
    assert!(agent_steps(&orch, run).await >= 1);
    assert!(ops.calls().is_empty());
}

/// B-L1: a layer bound for another project refuses the walk, a driven run's too: a `RunSecrets`
/// holds one project's layer, and a driven run's steps get the bound layer's env.
#[tokio::test]
async fn a_bound_layer_of_another_project_is_refused_even_for_a_driven_run() {
    let ops = answering();
    let orch = harness(Arc::clone(&ops)).await;
    let (_, target) = orch.driven().await;
    let row = orch
        .store
        .project(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read")
        .expect("htui is there");
    orch.store
        .set_project_target(ids::PROJECT_HTUI, row.updated_at, Some(target))
        .await
        .expect("the project's version is current");
    let secrets = RunSecrets::none();
    secrets
        .bind_components(
            ids::PROJECT_AGY,
            ComponentLayer {
                vars: BTreeMap::from([("DATABASE_URL".to_owned(), DATABASE_URL.to_owned())]),
                secrets: htui_core::secret::ResolvedSecrets::new(BTreeMap::new()),
            },
        )
        .expect("the first layer binds");
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);

    let (run, claimed) = with_engine!(&orch, &secrets, orch.component_ops(), &driver, |engine| {
        let engine = engine.with_runnable_kinds(TargetKind::ALL);
        let run = Box::pin(engine.enqueue(
            ids::HTUI_FEAT_3,
            RunMode::Manual,
            None,
            Some(ids::WORKSPACE_PLATFORM),
        ))
        .await
        .expect("the run is enqueued");
        (run, Box::pin(engine.claim(run)).await)
    });
    assert!(
        matches!(
            &claimed,
            Err(EngineError::Secrets(SecretError::Config(said))) if said == FOREIGN_PROJECT
        ),
        "{claimed:?}"
    );
    assert_eq!(agent_steps(&orch, run).await, 0, "no step got agy's layer");
    assert!(ops.calls().is_empty());
}

/// D9 (6): a cancel asked for before the bring-up starts nothing.
#[tokio::test]
async fn a_cancel_before_bring_up_starts_nothing() {
    let ops = answering();
    let orch = harness(Arc::clone(&ops)).await;
    add_db(&orch).await;
    orch.cancel_walks(std::time::Duration::ZERO);

    let started = start_in(&orch, ids::HTUI_FEAT_3, Some(ids::WORKSPACE_PLATFORM)).await;
    assert!(
        matches!(started, Err(EngineError::Cancelled { .. })),
        "the walk stops at its cancel: {started:?}"
    );
    assert!(ops.calls().is_empty(), "nothing was brought up");
}

/// A [`ComponentOps`] whose bring-up never answers: it says it was entered, then pends.
#[derive(Debug)]
struct Pends {
    entered: Arc<tokio::sync::Notify>,
}

impl ComponentOps for Pends {
    fn bring_up<'a>(
        &'a self,
        _req: &'a BringUp<'a>,
    ) -> OpsFuture<'a, Result<ComponentsUp, BringUpError>> {
        Box::pin(async move {
            self.entered.notify_one();
            std::future::pending().await
        })
    }
}

/// B-L2: a cancel that lands while the components come up stops the walk there: the bring-up
/// is dropped, the walk answers `Cancelled`, and the run is not failed. Real time, no child.
#[tokio::test]
async fn a_cancel_during_bring_up_cancels_cleanly() {
    let orch = harness(answering()).await;
    add_db(&orch).await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let pends = Pends {
        entered: Arc::clone(&entered),
    };
    let secrets = RunSecrets::none();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);

    let (run, claimed) = with_engine!(&orch, &secrets, Some(&pends), &driver, |engine| {
        let run = Box::pin(engine.enqueue(
            ids::HTUI_FEAT_3,
            RunMode::Manual,
            None,
            Some(ids::WORKSPACE_PLATFORM),
        ))
        .await
        .expect("the run is enqueued");
        let start = Box::pin(engine.claim(run));
        let cancel = async {
            entered.notified().await;
            orch.cancel_walks(std::time::Duration::ZERO);
        };
        let (claimed, ()) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            tokio::join!(start, cancel)
        })
        .await
        .expect("the cancel ends a bring-up that never answers");
        (run, claimed)
    });
    assert!(
        matches!(claimed, Err(EngineError::Cancelled { .. })),
        "the walk stops at its cancel: {claimed:?}"
    );
    let row = orch.run(run).await;
    assert_ne!(row.status, RunStatus::Failed, "{row:?}");
    assert_eq!(row.failure, None);
    assert_eq!(agent_steps(&orch, run).await, 0, "no session started");
}

/// D9 call site 3: an `AcceptArtifact` whose components cannot start is refused with
/// `EngineError::Components` before its lease; no row moves and it can be tried again.
#[tokio::test]
async fn a_refused_accept_writes_nothing() {
    accept_writes_nothing(FakeComponentOps::refusing("db did not come up: unhealthy")).await;
}

/// R-D2: on the accept path an unavailable bring-up is the same no-write refusal.
#[tokio::test]
async fn an_unavailable_accept_writes_nothing() {
    accept_writes_nothing(FakeComponentOps::unavailable(
        "db did not come up: unhealthy",
    ))
    .await;
}

/// An `AcceptArtifact` of the promoted `prd` step, with `refusing` lent after the promote, is
/// refused with `EngineError::Components` and writes nothing.
async fn accept_writes_nothing(refusing: FakeComponentOps) {
    let orch = harness(answering()).await;
    add_db(&orch).await;
    orch.store
        .create_repo(htui_core::model::NewRepo {
            id: htui_core::model::RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "htui".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the demo project has no repo yet");
    let (run, _) = started(&orch).await;
    let prd = orch
        .steps(run)
        .await
        .into_iter()
        .find(|step| step.role != StepRole::Stage)
        .expect("the parked step")
        .id;
    orch.dispatch(Command::PromoteStep {
        run,
        step: prd,
        chat_open: false,
    })
    .await
    .expect("a parked step is promotable");

    let refusing = Arc::new(refusing);
    let restarted = orch.restarted().with_component_ops(Arc::clone(&refusing));
    let steps = restarted.steps(run).await;
    let refused = restarted
        .dispatch(Command::AcceptArtifact {
            run,
            step: prd,
            chat_live: false,
        })
        .await
        .expect_err("the components were refused");
    let EngineError::Components {
        run: refused_run,
        reason,
    } = &refused
    else {
        panic!("`Components`, not {refused}");
    };
    assert_eq!(*refused_run, run);
    assert_eq!(reason, &components_failed("db did not come up: unhealthy"));
    assert_eq!(refusing.calls().len(), 1);
    assert_eq!(restarted.steps(run).await, steps, "no row moved");
    assert_eq!(
        restarted.run(run).await.status,
        RunStatus::AwaitingApproval,
        "the run stays parked at the promoted step"
    );
}

// -- T4b: the step env reaches sessions, verify and shells (plan D8) ---------------------------

/// The password the fake's layer answers as `PGPASSWORD`.
const PASSWORD: &str = "0123456789abcdef0123456789abcdef";

/// The first agent session of `phase`, attempt 1.
fn key(phase: &str) -> SessionKey<'_> {
    SessionKey {
        phase,
        attempt: 1,
        fanout_index: 0,
        call: 0,
    }
}

/// The env `prd`'s session was started with.
fn prd_env(orch: &FakeOrchestrator) -> BTreeMap<String, String> {
    orch.spec_for(&key("prd")).expect("prd started").env
}

/// The layer's two names, sorted.
fn layer_names() -> Vec<String> {
    vec!["DATABASE_URL".to_owned(), "PGPASSWORD".to_owned()]
}

/// Repoints `item` at a clone of its graph whose phases `mutate` has edited (`docker_live`'s
/// helper, copied: that module's is private to it).
async fn repoint(orch: &FakeOrchestrator, item: ItemId, mutate: impl Fn(&mut StepGraphPhase)) {
    let store = &orch.store;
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
            name: format!("{}-components-run-{id}", row.key),
            description: "a components_run case's edit of the live graph".to_owned(),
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
                reason: "a components_run case's edit of the live graph".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");
}

/// `FEAT-3`'s `prd` runs `cargo test` as its verify.
async fn prd_verifies(orch: &FakeOrchestrator) {
    repoint(orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "prd" {
            phase.verify_command = Some("cargo test".to_owned());
        }
    })
    .await;
}

/// D8: a session's env holds the component layer: the var and the password.
#[tokio::test]
async fn a_session_gets_the_layer_beneath_resolved_secrets() {
    let orch = harness(answering()).await;
    add_db(&orch).await;

    started(&orch).await;
    let env = prd_env(&orch);
    assert_eq!(
        env.get("DATABASE_URL").map(String::as_str),
        Some(DATABASE_URL)
    );
    assert_eq!(env.get("PGPASSWORD").map(String::as_str), Some(PASSWORD));
}

/// D8 precedence: a name the project's secrets resolve wins over the layer's; the layer's other
/// names still reach the session.
#[tokio::test]
async fn resolved_secrets_win_over_the_component_layer() {
    const RESOLVED: &str = "postgres://resolved@db.example:5432/htui";
    let orch = harness(answering()).await;
    add_db(&orch).await;
    orch.store.set_project_secret_columns(
        ids::PROJECT_HTUI,
        Some(INFISICAL),
        Some(r#"{"project_id":"p1","environment":"dev","path":"/"}"#),
    );
    orch.set_secret_source(Arc::new(FakeSecretSource::new(Arc::new(
        FakeSecretProvider::resolving(&[("DATABASE_URL", RESOLVED)]),
    ))));

    started(&orch).await;
    let env = prd_env(&orch);
    assert_eq!(env.get("DATABASE_URL").map(String::as_str), Some(RESOLVED));
    assert_eq!(env.get("PGPASSWORD").map(String::as_str), Some(PASSWORD));
}

/// D8: `plan_mcp` reads the unmerged map, so a server whose env names a `Secret` the layer
/// happens to carry is still skipped as missing; the session still gets the layer.
#[tokio::test]
async fn a_component_var_never_satisfies_an_mcp_secret() {
    let orch = harness(answering()).await.with_caps(DriverCaps {
        mcp_stdio: true,
        mcp_http: true,
        ..FakeDriver::full_caps()
    });
    add_db(&orch).await;
    let server = orch
        .store
        .create_mcp_server(NewMcpServer {
            id: McpServerId::new(),
            name: "docs".to_owned(),
            description: String::new(),
            transport: McpTransport::Stdio,
            command: "mcp-docs".to_owned(),
            args: Vec::new(),
            url: None,
            headers: Vec::new(),
            env: vec![(
                "API_TOKEN".to_owned(),
                EnvValue::Secret("DATABASE_URL".to_owned()),
            )],
            allow: Vec::new(),
            deny: Vec::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the server is legal");
    orch.store
        .set_skill_binding(
            BindingKey::project(server.id, ids::PROJECT_HTUI),
            None,
            BindingChange::Attach(Attachment {
                pinned_version: None,
                position: 0,
                activation: Activation::Always,
                globs: Vec::new(),
                languages: Vec::new(),
            }),
        )
        .await
        .expect("the attach is legal");

    let (run, _) = started(&orch).await;
    let spec = orch.spec_for(&key("prd")).expect("prd started");
    assert!(
        spec.mcp.iter().all(|server| server.name != "docs"),
        "{:?}",
        spec.mcp
            .iter()
            .map(|server| &server.name)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        spec.env.get("DATABASE_URL").map(String::as_str),
        Some(DATABASE_URL),
        "the session itself still gets the layer"
    );
    let prd = orch
        .steps(run)
        .await
        .into_iter()
        .find(|step| step.role != StepRole::Stage)
        .expect("prd's row");
    let record = prd.trim_record.expect("the prompt record");
    let choice = record["mcp_choices"]
        .as_array()
        .expect("the choices")
        .iter()
        .find(|choice| choice["name"] == serde_json::json!("docs"))
        .cloned()
        .expect("docs is a choice");
    assert_eq!(
        choice["outcome"],
        serde_json::json!({"skipped": {"secret_missing": "DATABASE_URL"}})
    );
}

/// D8: a node's verify gets the layer's names.
#[tokio::test]
async fn a_verify_command_gets_the_layer() {
    let orch = harness(answering()).await;
    add_db(&orch).await;
    prd_verifies(&orch).await;

    started(&orch).await;
    assert_eq!(orch.verifier.env_names(), [layer_names()]);
}

/// D8: an accept's verify gets the component env its own bring-up bound.
#[tokio::test]
async fn accept_verify_gets_the_component_env() {
    let orch = harness(answering()).await;
    add_db(&orch).await;
    prd_verifies(&orch).await;
    orch.store
        .create_repo(htui_core::model::NewRepo {
            id: htui_core::model::RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "htui".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the demo project has no repo yet");
    let (run, _) = started(&orch).await;
    let prd = orch
        .steps(run)
        .await
        .into_iter()
        .find(|step| step.role != StepRole::Stage)
        .expect("the parked step")
        .id;
    orch.dispatch(Command::PromoteStep {
        run,
        step: prd,
        chat_open: false,
    })
    .await
    .expect("a parked step is promotable");

    let restarted = orch.restarted();
    restarted
        .dispatch(Command::AcceptArtifact {
            run,
            step: prd,
            chat_live: false,
        })
        .await
        .expect("the accept walks");
    let asked = restarted.verifier.remaining();
    assert_eq!(
        asked.first().map(|(step, _)| *step),
        Some(prd),
        "the accept's verify comes first: {asked:?}"
    );
    let names = restarted.verifier.env_names();
    assert!(
        !names.is_empty() && names.iter().all(|names| names == &layer_names()),
        "every verify after the accept gets the layer: {names:?}"
    );
}

/// D8: a run's session opens its tools with the step env and its mask; the placed-shell pin is
/// the local one (no shell).
#[tokio::test]
async fn a_run_opens_its_tools_with_the_step_env() {
    let tools = Arc::new(FakeToolHost::default());
    let orch = harness(answering())
        .await
        .with_tool_host(Arc::clone(&tools));
    add_db(&orch).await;

    started(&orch).await;
    assert_eq!(
        tools.step_envs(),
        [StepEnvSeen {
            names: layer_names(),
            masked: true,
        }]
    );
    assert_eq!(tools.placed_shells(), [false]);
}

/// D8: a project that uses no component opens its tools with an empty env and no mask.
#[tokio::test]
async fn a_project_without_components_opens_tools_with_an_empty_env() {
    let tools = Arc::new(FakeToolHost::default());
    let orch = harness(answering())
        .await
        .with_tool_host(Arc::clone(&tools));

    started(&orch).await;
    assert_eq!(
        tools.step_envs(),
        [StepEnvSeen {
            names: Vec::new(),
            masked: false,
        }]
    );
}
