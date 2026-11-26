//! Candidate selection: the selector seam, fan-out indexes and a retried group's bases.

use super::*;

/// Blueprint H-8 in one assertion: `review` is produced at position 3, so `implement` at
/// position 2 may run without it; `plan` is produced earlier, so it may not.
#[test]
fn a_back_edge_input_is_optional_and_a_forward_one_is_not() {
    let snapshot: GraphSnapshot = serde_json::from_value(
        htui_core::fixtures::demo_data()
            .runs
            .into_iter()
            .find(|row| row.id == ids::RUN_1)
            .expect("the fixture holds RUN_1")
            .graph_snapshot
            .expect("RUN_1 carries a snapshot"),
    )
    .expect("the fixture snapshot is a `GraphSnapshot`");

    let implement = snapshot
        .phases
        .iter()
        .find(|phase| phase.name == "implement")
        .expect("the seeded `feature` graph has one");
    assert_eq!(implement.input_kinds, ["plan", "review"]);
    assert_eq!(
        required_inputs(implement, &snapshot, &[]),
        ["plan"],
        "`review` is the loop's back edge and cannot exist on attempt 1 (plan D21)"
    );

    let review = snapshot
        .phases
        .iter()
        .find(|phase| phase.name == "review")
        .expect("the seeded `feature` graph has one");
    assert_eq!(
        required_inputs(review, &snapshot, &[]),
        ["implement"],
        "nothing later produces `implement`, so it is required"
    );
}

/// The selector this milestone ships, and the one thing it must not be asked to decide.
#[test]
fn the_first_candidate_selector_takes_the_first_eligible() {
    let phase = SnapshotPhase {
        position: 0,
        name: "prd".to_owned(),
        fan_out: 1,
        gate: Gate::Always,
        gate_effective: Gate::Always,
        gate_hard: true,
        retry_limit: 1,
        input_kinds: Vec::new(),
        output_kind: "prd".to_owned(),
        isolation: htui_core::model::Isolation::Worktree,
        command_queue: htui_core::model::CommandQueue::Off,
        verify_command: None,
        deadline_seconds: Some(7200),
        template: htui_core::model::SnapshotTemplate {
            name: "prd".to_owned(),
            version: 1,
        },
        token_budget: None,
        candidates: Vec::new(),
        judge: None,
        persona: None,
        role: htui_core::model::NodeRole::Step,
        palette: false,
        plan_scope: None,
        divide: None,
        subgraph: None,
        mcp: Vec::new(),
        commands: Vec::new(),
        env: Vec::new(),
    };
    let candidates = vec![
        SnapshotCandidate {
            agent_id: ids::AGENT_CLAUDE,
            agent_name: "claude".to_owned(),
            model: "sonnet".to_owned(),
        },
        SnapshotCandidate {
            agent_id: ids::AGENT_CLAUDE_CLI,
            agent_name: "claude-cli".to_owned(),
            model: "default".to_owned(),
        },
    ];
    assert_eq!(
        FirstCandidate.select(&phase, &candidates, 0),
        Some(&candidates[0])
    );
    assert_eq!(
        FirstCandidate.select(&phase, &candidates, 2),
        Some(&candidates[0]),
        "`FirstCandidate` ignores the index: every candidate of a group runs on the first \
             eligible agent (plan D71, OQ-7)"
    );
    assert_eq!(FirstCandidate.select(&phase, &[], 0), None);
}

/// Plan D71: stage 1 hands the selector the candidate's `fanout_index`, and the step row carries
/// the selector's own answer rather than the first eligible candidate. A `fan_out = 1` phase
/// asks once, with `0`.
#[tokio::test]
async fn a_selector_is_asked_with_the_fanout_index() {
    let orch = FakeOrchestrator::demo();
    orch.store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
        .await
        .expect("the seeded run is queued and cancellable");
    orch.with_candidates(
        "prd",
        vec![
            (ids::AGENT_CLAUDE, "sonnet"),
            (ids::AGENT_AGY, "gemini-3.7-flash-high"),
        ],
    );

    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = htui_core::scrub::MinimalScrubber::new([]);
    let secrets = crate::secrets::RunSecrets::none();
    let selector = IndexSelector::default();
    let engine = super::super::Engine::new(super::super::EngineParts {
        store: &orch.store,
        graphs: &graphs,
        isolator: &orch.isolator,
        verifier: &orch.verifier,
        clock: &orch.clock,
        selector: &selector,
        sink: &orch,
        driver: &driver,
        policy: &super::super::ask_policy,
        control: &super::super::never_cancelled,
        scrubber: &scrubber,
        secrets: &secrets,
        app: orch
            .store
            .app_settings()
            .await
            .expect("MemStore never fails a read"),
        box_profile: orch
            .store
            .box_profile(orch.box_id())
            .await
            .expect("MemStore never fails a read")
            .expect("the demo fixture seeds this box"),
        box_id: orch.box_id(),
        owner: orch.owner(),
        dead_walks: &orch.dead_walks,
        user: orch.user(),
        tails: super::super::Tails::Walk,
        tools: None,
        targets: None,
        components: None,
    });

    let CommandOutcome::Started { run, .. } = engine
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("the walk starts")
    else {
        panic!("`StartRun` answers `Started`");
    };
    let steps = orch.steps(run).await;
    assert_eq!(steps.len(), 1, "`prd` parks at its `always` gate");
    assert_eq!(
        (
            steps[0].fanout_index,
            steps[0].agent_id,
            steps[0].model.as_deref()
        ),
        (0, Some(ids::AGENT_AGY), Some("gemini-3.7-flash-high")),
        "the row is the selector's answer for index 0, not the first eligible candidate"
    );
    assert_eq!(
        *selector
            .asked
            .lock()
            .expect("no panic holds the selector's lock"),
        [0],
        "a `fan_out = 1` phase asks once, for index 0"
    );
}

/// F2 O-L3: a repo-less fan-out group's candidates have no tree row, so each records its
/// session folder as `isolation_path`, as a single step does (MOD-145 P15): the Runs pane
/// opens it. (`PromoteStep` refuses every candidate, `PromoteCandidate`, so a candidate never
/// opens a chat from it.)
#[tokio::test]
async fn a_repo_less_candidate_records_its_session_folder() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.fan_out = 2;
            }
        })
        .await;

    let CommandOutcome::Started { run, .. } = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("the walk starts")
    else {
        panic!("`StartRun` answers `Started`");
    };
    let candidates: Vec<_> = harness
        .orch
        .steps(run)
        .await
        .into_iter()
        .filter(|step| step.phase_name == "prd")
        .collect();
    assert_eq!(candidates.len(), 2, "{candidates:?}");
    for step in &candidates {
        assert!(
            harness
                .orch
                .store
                .step_trees(step.id)
                .await
                .expect("MemStore never fails a read")
                .is_empty(),
            "no repo, no tree"
        );
        assert_eq!(
            step.isolation_path.as_deref(),
            Some(format!("/fake/trees/{run}/{}", step.id).as_str()),
            "candidate {}",
            step.fanout_index
        );
    }
}

/// F2 O-L3: a repo-less divided node's parts have no tree row either, so each records its
/// session folder as `isolation_path`.
#[tokio::test]
async fn a_repo_less_part_records_its_session_folder() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            phase.gate = Gate::Never;
            phase.input_kinds.clear();
        })
        .await;
    let store = &harness.orch.store;
    let graph = store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .expect("the item resolves to a graph")
        .graph
        .id;
    let mut body = store
        .graph_body(graph)
        .await
        .expect("MemStore never fails a read")
        .expect("the item's graph is there");
    let node = body
        .nodes
        .iter_mut()
        .find(|node| node.phase.name == "implement")
        .expect("FEAT-3's graph has `implement`");
    node.phase.split = htui_core::model::Split::Divide;
    node.phase.fan_out = 1;
    let phase = node.phase.id;
    node.parts = ["api", "ui"]
        .into_iter()
        .enumerate()
        .map(|(position, key)| htui_core::model::PhasePart {
            phase_id: phase,
            position: i32::try_from(position).expect("two parts"),
            key: key.to_owned(),
            title: format!("The {key}"),
            brief: format!("Build the {key} part."),
            owned_paths: vec![format!("src/{key}/**")],
            acceptance: None,
            agent_id: None,
            model: None,
            persona_id: None,
        })
        .collect();
    let revision = body.graph.revision;
    let outcome = store
        .replace_graph(graph, revision, body)
        .await
        .expect("the store takes the divided graph");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");

    let CommandOutcome::Started { run, .. } = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("the divided walk starts")
    else {
        panic!("`StartRun` answers `Started`");
    };
    let parts: Vec<_> = harness
        .orch
        .steps(run)
        .await
        .into_iter()
        .filter(|step| step.role == StepRole::Part)
        .collect();
    assert_eq!(parts.len(), 2, "{parts:?}");
    for part in &parts {
        assert_eq!(
            part.isolation_path.as_deref(),
            Some(format!("/fake/trees/{run}/{}", part.id).as_str()),
            "part {}",
            part.id
        );
    }
}

/// Plan D71 across a group: the selector is asked once per `fanout_index`, every index before
/// any row is written (blueprint F-K), and each candidate row carries **its own** answer — so a
/// selector keyed on the index spreads one group over two agents with no other change.
#[tokio::test]
async fn a_fanout_keyed_selector_may_choose_differently_per_index() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.fan_out = 2;
            }
        })
        .await;
    let orch = &harness.orch;
    orch.with_candidates(
        "prd",
        vec![
            (ids::AGENT_CLAUDE, "sonnet"),
            (ids::AGENT_AGY, "gemini-3.7-flash-high"),
        ],
    );

    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = htui_core::scrub::MinimalScrubber::new([]);
    let secrets = crate::secrets::RunSecrets::none();
    let selector = IndexSelector::default();
    let engine = super::super::Engine::new(super::super::EngineParts {
        store: &orch.store,
        graphs: &graphs,
        isolator: &orch.isolator,
        verifier: &orch.verifier,
        clock: &orch.clock,
        selector: &selector,
        sink: orch,
        driver: &driver,
        policy: &super::super::ask_policy,
        control: &super::super::never_cancelled,
        scrubber: &scrubber,
        secrets: &secrets,
        app: orch
            .store
            .app_settings()
            .await
            .expect("MemStore never fails a read"),
        box_profile: orch
            .store
            .box_profile(orch.box_id())
            .await
            .expect("MemStore never fails a read")
            .expect("the demo fixture seeds this box"),
        box_id: orch.box_id(),
        owner: orch.owner(),
        dead_walks: &orch.dead_walks,
        user: orch.user(),
        tails: super::super::Tails::Walk,
        tools: None,
        targets: None,
        components: None,
    });

    let CommandOutcome::Started { run, rest } = engine
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("the walk starts")
    else {
        panic!("`StartRun` answers `Started`");
    };
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0)),
        "an `always` group parks for a human selection (plan D49(2))"
    );
    let steps = orch.steps(run).await;
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.fanout_index, step.agent_id, step.status))
            .collect::<Vec<_>>(),
        [
            (0, Some(ids::AGENT_AGY), StepStatus::Done),
            (1, Some(ids::AGENT_CLAUDE), StepStatus::Done),
        ],
        "each candidate is its own selection, and both ran"
    );
    assert_eq!(
        *selector
            .asked
            .lock()
            .expect("no panic holds the selector's lock"),
        [0, 1],
        "asked once per index, in index order"
    );
}

/// Plan D65, blueprint F-D: `RetryStep` on any member of a parked group retires the whole slot
/// and admits the whole group again at `attempt + 1`; out of budget, the guard refuses and
/// nothing is written.
#[tokio::test]
async fn retry_on_a_parked_group_retries_the_whole_group() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.fan_out = 2;
                phase.retry_limit = 1;
            }
        })
        .await;
    let CommandOutcome::Started { run, rest } = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("the walk starts")
    else {
        panic!("`StartRun` answers `Started`");
    };
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0)),
        "an `always` group parks for a human"
    );
    let member = harness
        .orch
        .steps(run)
        .await
        .into_iter()
        .find(|step| step.fanout_index == 1)
        .expect("the group has index 1")
        .id;

    let outcome = harness
        .dispatch(Command::RetryStep { run, step: member })
        .await
        .expect("a parked group retries as a whole");
    let CommandOutcome::Retried { step, rest } = outcome else {
        panic!("`RetryStep` answers `Retried`, not {outcome:?}");
    };
    assert_eq!(step, member);
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0)),
        "attempt 2's group parks again"
    );
    let steps = harness.orch.steps(run).await;
    let slot = |attempt: i32| {
        steps
            .iter()
            .filter(|step| step.position == 0 && step.attempt == attempt)
            .map(|step| (step.fanout_index, step.status))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        slot(1),
        [(0, StepStatus::Superseded), (1, StepStatus::Superseded)],
        "the whole slot was retired, not the one member named"
    );
    assert_eq!(
        slot(2),
        [(0, StepStatus::Done), (1, StepStatus::Done)],
        "the whole group was admitted again"
    );

    let before = harness.orch.steps(run).await;
    let stale = harness
        .dispatch(Command::RetryStep { run, step: member })
        .await
        .expect_err("a member of the retired slot names nothing to retry");
    assert!(
        matches!(
            stale,
            EngineError::StaleSlot { step, attempt: 1, latest: 2 } if step == member
        ),
        "{stale}"
    );
    let current = before
        .iter()
        .find(|step| step.attempt == 2 && step.fanout_index == 0)
        .expect("attempt 2 has index 0")
        .id;
    let refused = harness
        .dispatch(Command::RetryStep { run, step: current })
        .await
        .expect_err("attempt 3 is out of budget");
    assert!(
        matches!(refused, EngineError::RetryExhausted { attempt: 2, .. }),
        "{refused}"
    );
    assert_eq!(
        harness.orch.steps(run).await,
        before,
        "and nothing was written"
    );
}

/// ANA-2 `:754-758`: a retried group starts from the base its retired slot started from, read
/// off that slot's `before_hash` rows. Rows that disagree name no one base, so the group is
/// refused rather than started from the checkout's `HEAD`, and no candidate is prepared.
#[tokio::test]
async fn a_retried_group_whose_retired_bases_disagree_is_refused() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    // A base is a row per repo in scope, and the demo fixture holds no repo.
    harness
        .orch
        .store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "htui".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the project has no repo yet");
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.fan_out = 2;
                phase.retry_limit = 1;
            }
        })
        .await;
    let CommandOutcome::Started { run, .. } = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("the walk starts")
    else {
        panic!("`StartRun` answers `Started`");
    };
    let slot: Vec<_> = harness
        .orch
        .steps(run)
        .await
        .into_iter()
        .filter(|step| step.position == 0 && step.fanout_index >= 0)
        .collect();
    let mut moved = harness
        .orch
        .store
        .step_commits(slot[1].id)
        .await
        .expect("MemStore never fails a read");
    moved[0].before_hash = "fake:elsewhere".to_owned();
    harness
        .orch
        .store
        .record_commits(StepFence::Unleased, slot[1].id, &moved[..1])
        .await
        .expect("the row is the step's own");
    let prepares = harness.orch.isolator.prepares();

    let refused = harness
        .dispatch(Command::RetryStep {
            run,
            step: slot[0].id,
        })
        .await
        .expect_err("two bases for one repo name no base to retry from");
    assert!(
        matches!(
            &refused,
            EngineError::GroupBase { position: 0, attempt: 2, reason, .. }
                if reason.contains("fake:elsewhere")
        ),
        "{refused}"
    );
    assert_eq!(
        harness.orch.isolator.prepares(),
        prepares,
        "no candidate of attempt 2 was prepared"
    );
}
