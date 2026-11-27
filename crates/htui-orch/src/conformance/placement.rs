//! MOD-44 M2 T8, M3 T8 a driven run works in its place.

use super::*;

// -- MOD-44 M2 T8: a driven run works in its place (plan P28, P29, P31) --------------------------

/// The relay helper's path a placed session's htui server is started as (P24).
pub(super) const RELAY_BINARY: &str = "/htui/bin/htui";

/// The relay's address on the target (P24).
pub(super) const RELAY_ADDRESS: &str = "/htui/relay/htui-mcp.sock";

/// Where the place's isolator puts its trees: under the target's run root, as `ChannelIsolator`
/// does (P26).
pub(super) const PLACE_TREES: &str = "/htui/htui-runs/placed";

/// Where the snapshots double says it copied a tree to, on this box.
pub(super) const SNAPSHOT_ROOT: &str = "/fake/snapshots";

/// The snapshots double's refusal.
pub(super) const SNAPSHOT_REFUSED: &str = "git archive exited 128";

impl htui_agent::placement::LaunchDecorator for PlaceDecorator {
    fn describe(&self) -> String {
        "container htui-run-placed".to_owned()
    }

    fn wrap(
        &self,
        _launch: &htui_agent::launch::ResolvedLaunch,
        _cwd: &std::path::Path,
        _stdin: bool,
    ) -> htui_agent::error::Result<htui_agent::placement::Wrapped> {
        Err(htui_agent::error::DriverError::Spawn(
            "the conformance place spawns nothing".to_owned(),
        ))
    }
}

impl PlaceSnapshots {
    /// Every directory ending in `suffix` is refused from now on.
    pub(super) fn refuse(&self, suffix: &str) {
        self.refused
            .lock()
            .expect("no panic holds the snapshots' lock")
            .push(suffix.to_owned());
    }

    /// The directories asked for, in order.
    pub(super) fn asked(&self) -> Vec<String> {
        self.asked
            .lock()
            .expect("no panic holds the snapshots' lock")
            .clone()
    }

    /// Where the double copies `dir` to.
    pub(super) fn copy_of(dir: &str) -> std::path::PathBuf {
        std::path::Path::new(SNAPSHOT_ROOT).join(dir.trim_start_matches('/'))
    }
}

impl crate::target::ops::TreeSnapshots for PlaceSnapshots {
    fn snapshot<'a>(
        &'a self,
        dir: &'a str,
    ) -> crate::target::ops::OpsFuture<'a, Result<crate::target::ops::TreeSnapshot, String>> {
        self.asked
            .lock()
            .expect("no panic holds the snapshots' lock")
            .push(dir.to_owned());
        let refused = self
            .refused
            .lock()
            .expect("no panic holds the snapshots' lock")
            .iter()
            .any(|suffix| dir.ends_with(suffix.as_str()));
        Box::pin(std::future::ready(if refused {
            Err(SNAPSHOT_REFUSED.to_owned())
        } else {
            Ok(crate::target::ops::TreeSnapshot::unguarded(Self::copy_of(
                dir,
            )))
        }))
    }
}

impl PlaceParts {
    pub(super) fn new() -> Self {
        let isolator = FakeIsolator::new();
        isolator.root_trees_at(PLACE_TREES);
        Self {
            isolator: Arc::new(isolator),
            verifier: Arc::new(FakeVerifier::new()),
            snapshots: Arc::new(PlaceSnapshots::default()),
            decorator: Arc::new(PlaceDecorator),
            mcp_dir: htui_agent::placement::MountedDir {
                here: "/fake/run-dirs/placed".into(),
                there: "/htui/run".into(),
            },
        }
    }

    /// The place `FakeTargets::with_place` answers with.
    pub(super) fn place(&self) -> crate::target::ops::RunPlace {
        crate::target::ops::RunPlace {
            isolator: Arc::clone(&self.isolator) as Arc<dyn crate::isolate::Isolator>,
            verifier: Arc::clone(&self.verifier) as Arc<dyn crate::verify::Verifier>,
            snapshots: Arc::clone(&self.snapshots) as Arc<dyn crate::target::ops::TreeSnapshots>,
            session: Some(htui_agent::placement::TargetSession {
                decorator: Arc::clone(&self.decorator),
                mcp_dir: Some(self.mcp_dir.clone()),
                relay: Some(htui_agent::placement::RelayView {
                    binary: RELAY_BINARY.to_owned(),
                    address: RELAY_ADDRESS.to_owned(),
                }),
            }),
        }
    }
}

/// `prd`'s first session, the one every placed case reads.
pub(super) fn prd_session() -> SessionKey<'static> {
    session("prd", 0)
}

/// The launch the probe recorded for `agent` on the driven run's child box (D58's row rules over
/// the target box).
pub(super) async fn record_launch_on_child<O: Orchestrate>(
    orch: &O,
    agent: AgentId,
) -> htui_agent::launch::ResolvedLaunch {
    let (child, _) = orch.driven().await;
    let launch = htui_agent::launch::ResolvedLaunch {
        command: "/usr/local/bin/agent-acp".to_owned(),
        args: vec!["--acp".to_owned()],
        env: std::collections::BTreeMap::new(),
        env_remove: Vec::new(),
    };
    let probe = htui_agent::probe::ProbeSnapshot {
        transport: htui_core::model::Transport::Acp,
        resolved: Some(launch.clone()),
        tools: std::collections::BTreeMap::new(),
        handshake: None,
        credential: None,
        status: htui_agent::probe::ProbeStatus::Ready,
        stderr_tail: None,
        source: htui_agent::probe::ProbeSource::default(),
        manual: std::collections::BTreeMap::new(),
    };
    orch.store()
        .upsert_agent_box(&AgentBox {
            agent_id: agent,
            box_id: child,
            enabled: true,
            version: None,
            path: None,
            probed_at: Some(orch.clock().now()),
            quota: None,
            quota_at: None,
            updated_at: orch.clock().now(),
            probe: Some(probe.to_value()),
        })
        .await
        .expect("the child box takes an `agent_box` row");
    launch
}

/// The run's agent steps, stage rows left out.
pub(super) async fn agent_steps<O: Orchestrate>(orch: &O, run: RunId) -> Vec<RunStep> {
    steps_of(orch, run)
        .await
        .into_iter()
        .filter(|step| step.role != StepRole::Stage)
        .collect()
}

/// The `open`s of the lifecycle so far.
pub(super) fn opens<O: Orchestrate>(orch: &O) -> usize {
    orch.targets()
        .lifecycle()
        .iter()
        .filter(|call| matches!(call, HostCall::Open { .. }))
        .count()
}

/// [`case`] for MOD-44 M2 T8's placed cases (plan P28, P29, P31).
pub(super) fn placed_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_driven_runs_tree_calls_reach_its_place_only" => {
            Box::pin(a_driven_runs_tree_calls_reach_its_place_only(harness))
        }
        "a_local_run_beside_a_placed_one_keeps_this_boxs_isolator" => Box::pin(
            a_local_run_beside_a_placed_one_keeps_this_boxs_isolator(harness),
        ),
        "a_driven_runs_verify_runs_on_its_place" => {
            Box::pin(a_driven_runs_verify_runs_on_its_place(harness))
        }
        "a_placed_session_starts_from_the_childs_recorded_launch_relayed" => {
            Box::pin(a_placed_session_starts_from_the_childs_recorded_launch_relayed(harness))
        }
        "a_placed_session_without_a_recorded_launch_has_none" => {
            Box::pin(a_placed_session_without_a_recorded_launch_has_none(harness))
        }
        "a_placed_run_opens_before_each_session_and_a_refused_open_fails_the_step" => Box::pin(
            a_placed_run_opens_before_each_session_and_a_refused_open_fails_the_step(harness),
        ),
        "a_refused_place_fails_the_step_as_a_refused_isolation" => Box::pin(
            a_refused_place_fails_the_step_as_a_refused_isolation(harness),
        ),
        "a_placed_sessions_tools_are_opened_with_its_shell" => {
            Box::pin(a_placed_sessions_tools_are_opened_with_its_shell(harness))
        }
        "a_placed_runs_excerpts_read_snapshots" => {
            Box::pin(a_placed_runs_excerpts_read_snapshots(harness))
        }
        "a_placed_runs_env_files_and_capture_pins_go_through_its_place" => {
            Box::pin(a_placed_runs_env_files_and_capture_pins_go_through_its_place(harness))
        }
        "a_copy_phase_on_a_placed_run_notes_it_once" => {
            Box::pin(a_copy_phase_on_a_placed_run_notes_it_once(harness))
        }
        "a_driven_run_with_no_repos_works_on_its_place" => {
            Box::pin(a_driven_run_with_no_repos_works_on_its_place(harness))
        }
        _ => return None,
    })
}

/// MOD-44 P28: every tree call of a driven run reaches its place's isolator and none reaches the
/// engine's; every tree row is under the place's root.
pub(super) async fn a_driven_runs_tree_calls_reach_its_place_only<H: CaseHarness>(harness: &H) {
    let parts = PlaceParts::new();
    let orch = harness.fresh().placed(parts.place());
    let (run, _, _) = parked_driven(&orch).await;
    let calls = parts.isolator.call_log();
    for step in agent_steps(&orch, run).await {
        assert!(
            calls.contains(&IsolatorCall::Prepare(step.id))
                && calls.contains(&IsolatorCall::Capture(step.id)),
            "step {} was prepared and captured in the place: {calls:?}",
            step.id
        );
        for tree in orch
            .store()
            .step_trees(step.id)
            .await
            .expect("MemStore never fails a read")
        {
            assert!(tree.path.starts_with(PLACE_TREES), "{tree:?}");
        }
    }
    assert!(
        !parts.isolator.diff_requests().is_empty() || !calls.is_empty(),
        "the place answered the run's tree calls"
    );
    assert_eq!(
        orch.isolator().call_log(),
        [],
        "none reached this box's isolator"
    );
    assert!(orch.isolator().env_file_requests().is_empty());
    assert!(orch.isolator().diff_requests().is_empty());
    assert!(orch.isolator().changed_path_requests().is_empty());
}

/// MOD-44 P28: a local run beside a placed driven one is the reverse: its tree calls reach this
/// box's isolator, and none reaches the place's. The local run walks first and is cancelled, since
/// the two would overlap by paths while both are live.
pub(super) async fn a_local_run_beside_a_placed_one_keeps_this_boxs_isolator<H: CaseHarness>(
    harness: &H,
) {
    let parts = PlaceParts::new();
    let orch = harness.fresh().placed(parts.place());
    let (local, _) = start(&orch, ids::HTUI_ANA_2).await;
    assert!(!run_of(&orch, local).await.is_driven());
    // Ended, so the driven run's paths are free.
    orch.dispatch(Command::CancelRun { run: local })
        .await
        .expect("the parked local run is cancellable");
    let local_steps = agent_steps(&orch, local).await;
    assert!(!local_steps.is_empty(), "the local run walked a step");
    let here = orch.isolator().call_log();
    for step in &local_steps {
        assert!(
            here.contains(&IsolatorCall::Prepare(step.id)),
            "the local step {} was prepared on this box: {here:?}",
            step.id
        );
    }
    assert_eq!(
        parts.isolator.call_log(),
        [],
        "the local run made no call on the place"
    );
    let (driven, _, _) = parked_driven(&orch).await;
    assert_eq!(
        orch.isolator().call_log(),
        here,
        "the driven run made no call here"
    );
    let placed = parts.isolator.call_log();
    for step in agent_steps(&orch, driven).await {
        assert!(
            placed.contains(&IsolatorCall::Prepare(step.id)),
            "{placed:?}"
        );
    }
}

/// MOD-44 P28: a driven run's verify command runs on its place's verifier.
pub(super) async fn a_driven_runs_verify_runs_on_its_place<H: CaseHarness>(harness: &H) {
    let parts = PlaceParts::new();
    let orch = harness.fresh().placed(parts.place());
    feat_3_gated(&orch, Gate::Never, |phase| {
        if phase.name == "prd" {
            phase.verify_command = Some("cargo test".to_owned());
        }
    })
    .await;
    driven_repos(&orch).await;
    let run = orch
        .enqueue_driven(ids::HTUI_FEAT_3)
        .await
        .expect("the driven target is runnable in tests");
    assert_eq!(
        claimed_rest(&orch, run).await.run,
        RunStatus::AwaitingApproval
    );
    let steps = agent_steps(&orch, run).await;
    let asked: Vec<StepId> = parts
        .verifier
        .remaining()
        .into_iter()
        .map(|(step, _)| step)
        .collect();
    assert!(
        asked.contains(&at(&steps, 0, 1).id),
        "prd's verify ran on the place: {asked:?}"
    );
    assert_eq!(
        usize::try_from(parts.verifier.runs()).ok(),
        Some(steps.len()),
        "every step's verify went there"
    );
    assert_eq!(orch.verifier().runs(), 0, "and none on this box");
}

/// MOD-44 P19, P24, P28: the driven session's spec carries a place with the launch recorded on
/// the child box, its cwd is the place's `Prepared`, and htui's own server is relayed.
pub(super) async fn a_placed_session_starts_from_the_childs_recorded_launch_relayed<
    H: CaseHarness,
>(
    harness: &H,
) {
    let parts = PlaceParts::new();
    let host = Arc::new(crate::fake::FakeToolHost::default());
    let orch = harness
        .fresh()
        .placed(parts.place())
        .hosted_by(Arc::clone(&host));
    let (run, _, _) = driven_feat_3(&orch).await;
    let launch = record_launch_on_child(&orch, ids::AGENT_CLAUDE).await;
    assert_eq!(
        claimed_rest(&orch, run).await.run,
        RunStatus::AwaitingApproval
    );
    let spec = spec_of(&orch, &prd_session());
    assert_eq!(spec.agent_id, ids::AGENT_CLAUDE, "prd's agent");
    let place = spec.place.as_ref().expect("a placed session");
    assert!(Arc::ptr_eq(&place.decorator, &parts.decorator));
    assert_eq!(place.launch.as_ref(), Some(&launch));
    assert_eq!(place.mcp_dir.as_ref(), Some(&parts.mcp_dir));
    assert_eq!(
        spec.cwd,
        std::path::PathBuf::from(PLACE_TREES),
        "the place's cwd"
    );
    let htui = spec.mcp.first().expect("htui's own server");
    assert_eq!(htui.command, RELAY_BINARY, "relayed: {htui:?}");
    assert_eq!(
        htui.env.get(crate::fake::FAKE_ADDR_ENV).map(String::as_str),
        Some(RELAY_ADDRESS)
    );
    let relayed = host.relayed_calls();
    assert!(!relayed.is_empty());
    assert!(
        relayed.iter().all(|call| call.server == "htui"
            && call.binary == RELAY_BINARY
            && call.address == RELAY_ADDRESS),
        "{relayed:?}"
    );
}

/// MOD-44 P19: with no launch recorded on the child box, the spec's place has none, and the
/// adapter answers `not_probed_on_target` (`placed_launch`).
pub(super) async fn a_placed_session_without_a_recorded_launch_has_none<H: CaseHarness>(
    harness: &H,
) {
    let parts = PlaceParts::new();
    let orch = harness.fresh().placed(parts.place());
    parked_driven(&orch).await;
    let spec = spec_of(&orch, &prd_session());
    let place = spec.place.expect("a placed session");
    assert_eq!(place.launch, None);
}

/// MOD-44 P31: the place is opened before each session, and an `open` refused before one fails
/// that step as a spawn failure with no driver call.
pub(super) async fn a_placed_run_opens_before_each_session_and_a_refused_open_fails_the_step<
    H: CaseHarness,
>(
    harness: &H,
) {
    let parts = PlaceParts::new();
    let orch = harness.fresh().placed(parts.place());
    let (run, _, _) = parked_driven(&orch).await;
    let sessions = agent_steps(&orch, run).await.len();
    assert!(sessions >= 2, "FEAT-3 walks two phases");
    assert_eq!(
        opens(&orch),
        2 + sessions,
        "one at prepare, one as the place is read, one before each session"
    );

    let parts = PlaceParts::new();
    let orch = harness.fresh().placed(parts.place());
    let (run, _, _) = driven_feat_3(&orch).await;
    // prd's session is held once started, past its own open: the next open is the one after.
    let hold = orch.hold_sessions(&[("prd", 1)]);
    let walk = orch.claim(run);
    let refuse = async {
        hold.live(1).await;
        orch.targets().refuse_open(UNREACHABLE);
        hold.release();
    };
    let (claimed, ()) = futures::join!(walk, refuse);
    drop(claimed);
    assert!(orch.spec_for(&prd_session()).is_some(), "prd started");
    let steps = agent_steps(&orch, run).await;
    let failed: Vec<&RunStep> = steps
        .iter()
        .filter(|step| step.status == StepStatus::Failed)
        .collect();
    let [failed] = failed.as_slice() else {
        panic!("one failed step: {steps:?}");
    };
    assert_ne!(
        failed.position,
        at(&steps, 0, 1).position,
        "the step after prd"
    );
    assert!(
        orch.spec_for(&SessionKey {
            phase: "review",
            attempt: 1,
            fanout_index: 0,
            call: 0,
        })
        .is_none(),
        "no driver call for the refused step"
    );
    let row = run_of(&orch, run).await;
    assert_eq!(row.status, RunStatus::Failed);
    assert!(
        row.failure
            .as_deref()
            .is_some_and(|text| text.contains(UNREACHABLE)),
        "{row:?}"
    );
}

/// MOD-44 P28: a `place` the targets refuse fails the step it was read for as a refused
/// isolation (a refused prepare's hard failure), before any tree or driver call, and the run
/// with it.
pub(super) async fn a_refused_place_fails_the_step_as_a_refused_isolation<H: CaseHarness>(
    harness: &H,
) {
    let parts = PlaceParts::new();
    let orch = harness.fresh().placed(parts.place());
    let (run, _, _) = driven_feat_3(&orch).await;
    orch.targets().refuse_place(UNREACHABLE);
    // A prepare's refusal: `walk_step`'s hard failure settles the step and the run, then raises.
    let claimed = orch.claim(run).await;
    assert!(
        matches!(
            &claimed,
            Err(EngineError::Isolate(crate::isolate::IsolateError::Refused(reason)))
                if reason == UNREACHABLE
        ),
        "{claimed:?}"
    );
    let steps = agent_steps(&orch, run).await;
    assert_eq!(at(&steps, 0, 1).status, StepStatus::Failed, "{steps:?}");
    assert!(orch.spec_for(&prd_session()).is_none(), "no driver call");
    assert_eq!(
        parts.isolator.call_log(),
        [IsolatorCall::Cleanup(run)],
        "nothing was prepared in the place; the run's end cleans it up there"
    );
    assert_eq!(
        orch.isolator().call_log(),
        [],
        "and nothing reached this box"
    );
    let refusal = crate::isolate::IsolateError::Refused(UNREACHABLE.to_owned()).to_string();
    let row = run_of(&orch, run).await;
    assert_eq!(row.status, RunStatus::Failed);
    assert!(
        row.failure
            .as_deref()
            .is_some_and(|text| text.contains(&refusal)),
        "{row:?}"
    );
}

/// MOD-44 P29a: a placed session's tools are opened with a shell, `command_run` is exposed per
/// the phase as on this box, and the prompt's section agrees.
pub(super) async fn a_placed_sessions_tools_are_opened_with_its_shell<H: CaseHarness>(harness: &H) {
    let parts = PlaceParts::new();
    let host = Arc::new(crate::fake::FakeToolHost::default());
    let orch = harness
        .fresh()
        .placed(parts.place())
        .hosted_by(Arc::clone(&host));
    // Declared before the target's child box is made, so it carries the tag too.
    declare_tags(&orch, &["heavy_build"]).await;
    require_tags(&orch, ids::HTUI_FEAT_3, &["heavy_build"]).await;
    let (run, _, _) = driven_feat_3(&orch).await;
    assert_eq!(
        claimed_rest(&orch, run).await.run,
        RunStatus::AwaitingApproval
    );
    let shells = host.placed_shells();
    assert!(
        !shells.is_empty() && shells.iter().all(|shell| *shell),
        "{shells:?}"
    );
    let spec = spec_of(&orch, &prd_session());
    assert!(spec.tools.command_run, "exposed per the phase");
    let steps = agent_steps(&orch, run).await;
    let sections = prompt_sections(&orch, at(&steps, 0, 1).id).await;
    assert!(
        sections.iter().any(|section| section == "command_queue"),
        "the prompt agrees: {sections:?}"
    );
}

/// MOD-44 P29b: a placed run's excerpt roots are its snapshots of the step's trees; a refused
/// snapshot is that repo's `no_path` root, with the note.
pub(super) async fn a_placed_runs_excerpts_read_snapshots<H: CaseHarness>(harness: &H) {
    let parts = PlaceParts::new();
    let orch = harness.fresh().placed(parts.place());
    let (run, _, local) = driven_feat_3(&orch).await;
    parts.snapshots.refuse(&local.to_string());
    assert_eq!(
        claimed_rest(&orch, run).await.run,
        RunStatus::AwaitingApproval
    );
    let steps = agent_steps(&orch, run).await;
    let prd = at(&steps, 0, 1);
    let trees = orch
        .store()
        .step_trees(prd.id)
        .await
        .expect("MemStore never fails a read");
    let asked = parts.snapshots.asked();
    for tree in &trees {
        assert!(asked.contains(&tree.path), "{} in {asked:?}", tree.path);
    }
    let record = prd.trim_record.clone().expect("prd's prompt was recorded");
    let roots = record["excerpts"]["roots"]
        .as_array()
        .expect("the audit's roots")
        .iter()
        .map(|root| {
            (
                root["repo"].as_str().unwrap_or_default().to_owned(),
                root["source"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect::<Vec<_>>();
    assert!(
        roots.contains(&("htui".to_owned(), "run_step_tree".to_owned()))
            && roots.contains(&("docs".to_owned(), "no_path".to_owned())),
        "{roots:?}"
    );
    let notes: Vec<String> = record["notes"]
        .as_array()
        .expect("the record's notes")
        .iter()
        .filter_map(|note| note.as_str().map(str::to_owned))
        .collect();
    let refused = trees
        .iter()
        .find(|tree| tree.repo_id == local)
        .expect("docs has a tree");
    let note = crate::engine::target::excerpt_not_copied("docs", "driven docker", SNAPSHOT_REFUSED);
    assert!(notes.contains(&note), "{note:?} in {notes:?}");
    assert!(refused.path.starts_with(PLACE_TREES));
}

/// MOD-44 P29c: the env-file check and the capture's pin paths go through the place's isolator.
pub(super) async fn a_placed_runs_env_files_and_capture_pins_go_through_its_place<
    H: CaseHarness,
>(
    harness: &H,
) {
    let parts = PlaceParts::new();
    let orch = harness.fresh().placed(parts.place());
    feat_3_gated(&orch, Gate::Never, |phase| {
        if phase.name == "prd" {
            phase.retry_limit = 1;
            phase.verify_command = Some("cargo test".to_owned());
        }
    })
    .await;
    let mut report = FakeVerifier::fail(1);
    report.output = FAILING_OUTPUT.to_owned();
    parts.verifier.script_report(report);
    driven_repos(&orch).await;
    set_light_model(&orch);
    script_capture(
        &orch,
        &capture_answer_with(&[("Stale offline data", &["src/lib.rs"], &[])]),
    );
    let run = orch
        .enqueue_driven(ids::HTUI_FEAT_3)
        .await
        .expect("the driven target is runnable in tests");
    assert_eq!(
        claimed_rest(&orch, run).await.run,
        RunStatus::AwaitingApproval
    );
    assert!(
        !parts.isolator.env_file_requests().is_empty(),
        "the env-file check ran in the place"
    );
    assert!(orch.isolator().env_file_requests().is_empty());
    let report = request_and_collect(&orch, run, &[]).await;
    assert_eq!(report.rest.run, RunStatus::Done);
    let capture = capture_row(&steps_of(&orch, run).await);
    assert_eq!(capture.status, StepStatus::Done);
    assert!(
        !parts.isolator.paths_at_requests().is_empty(),
        "the capture's pin paths were read in the place"
    );
    assert!(orch.isolator().paths_at_requests().is_empty());
    // Review (T8 repair): the capture's own session is placed, so its tree is prepared in the
    // place and its cwd is the place's, never a directory on this box.
    assert!(
        parts
            .isolator
            .call_log()
            .contains(&IsolatorCall::Prepare(capture.id)),
        "the capture row was prepared in the place"
    );
    assert_eq!(prepares_of(&orch, capture.id), 0, "nothing prepared here");
    let spec = spec_of(&orch, &session(htui_core::model::CAPTURE_KEY, 0));
    assert!(spec.place.is_some(), "the capture session is placed");
    assert_eq!(
        spec.cwd,
        std::path::PathBuf::from(PLACE_TREES),
        "the place's cwd"
    );
}

/// MOD-44 Q-3: a `copy` phase on a placed run works as a worktree, and the item is told once per
/// run.
pub(super) async fn a_copy_phase_on_a_placed_run_notes_it_once<H: CaseHarness>(harness: &H) {
    let parts = PlaceParts::new();
    let orch = harness.fresh().placed(parts.place());
    feat_3_gated(&orch, Gate::Never, |phase| {
        phase.isolation = Some(Isolation::Copy);
    })
    .await;
    driven_repos(&orch).await;
    let run = orch
        .enqueue_driven(ids::HTUI_FEAT_3)
        .await
        .expect("the driven target is runnable in tests");
    assert_eq!(
        claimed_rest(&orch, run).await.run,
        RunStatus::AwaitingApproval
    );
    assert!(agent_steps(&orch, run).await.len() >= 2, "two copy steps");
    let note = crate::target::isolate::copy_ran_as_worktree();
    assert_eq!(
        notes_of(&orch, ids::HTUI_FEAT_3)
            .await
            .iter()
            .filter(|body| **body == note)
            .count(),
        1
    );
}

/// MOD-44 R1 O-H1: a driven run whose scope holds no repo has no `run_collect` row, and once its
/// prepare is done it still works on its place: every step is prepared there, none here.
pub(super) async fn a_driven_run_with_no_repos_works_on_its_place<H: CaseHarness>(harness: &H) {
    let parts = PlaceParts::new();
    let orch = harness.fresh().placed(parts.place());
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    let run = orch
        .enqueue_driven(ids::HTUI_FEAT_3)
        .await
        .expect("the driven target is runnable in tests");
    assert!(
        run_of(&orch, run).await.repo_scope.is_empty(),
        "the demo project holds no repo"
    );
    let rest = claimed_rest(&orch, run).await;
    assert!(
        collects_of(&orch, run).await.is_empty(),
        "no repo is seeded"
    );
    let steps = agent_steps(&orch, run).await;
    assert!(!steps.is_empty(), "the run walked a step: {rest:?}");
    let placed = parts.isolator.call_log();
    for step in &steps {
        assert!(
            placed.contains(&IsolatorCall::Prepare(step.id)),
            "step {} was prepared in the place: {placed:?}",
            step.id
        );
    }
    assert_eq!(
        orch.isolator().call_log(),
        [],
        "none reached this box's isolator"
    );
}

// -- MOD-44 M3 T8: a driven run's walk reads its target box (plan P47, P48) ----------------------

/// [`case`] for MOD-44 M3 T8's target-box cases (plan P47, P48).
pub(super) fn target_box_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_driven_runs_selection_reads_the_child_boxs_agent_rows" => Box::pin(
            a_driven_runs_selection_reads_the_child_boxs_agent_rows(harness),
        ),
        "a_local_runs_selection_reads_this_box_beside_a_driven_one" => Box::pin(
            a_local_runs_selection_reads_this_box_beside_a_driven_one(harness),
        ),
        "a_driven_runs_resume_resolves_against_the_childs_rows" => Box::pin(
            a_driven_runs_resume_resolves_against_the_childs_rows(harness),
        ),
        "a_driven_runs_prompt_describes_the_child_box" => {
            Box::pin(a_driven_runs_prompt_describes_the_child_box(harness))
        }
        "a_driven_sessions_tools_describe_the_child_box" => {
            Box::pin(a_driven_sessions_tools_describe_the_child_box(harness))
        }
        "a_driven_runs_notes_and_lease_name_this_box" => {
            Box::pin(a_driven_runs_notes_and_lease_name_this_box(harness))
        }
        _ => return None,
    })
}

/// `agent`'s `agent_box` row on `on`, switched `enabled`.
pub(super) async fn agent_row<O: Orchestrate>(
    orch: &O,
    agent: AgentId,
    on: htui_core::model::BoxId,
    enabled: bool,
) {
    orch.store()
        .upsert_agent_box(&AgentBox {
            agent_id: agent,
            box_id: on,
            enabled,
            version: None,
            path: None,
            probed_at: None,
            quota: None,
            quota_at: None,
            updated_at: orch.clock().now(),
            probe: None,
        })
        .await
        .expect("the box takes an `agent_box` row");
}

/// The two candidates of `prd` (`FEAT-3`'s first phase) and `research` (`ANA-2`'s), in this
/// preference order.
pub(super) fn claude_then_agy<O: Orchestrate>(orch: &O) {
    for phase in ["prd", "research"] {
        orch.with_candidates(
            phase,
            vec![
                (ids::AGENT_CLAUDE, "sonnet"),
                (ids::AGENT_AGY, "gemini-3.7-flash-high"),
            ],
        );
    }
}

/// The agent of the run's first agent step.
pub(super) async fn first_agent<O: Orchestrate>(orch: &O, run: RunId) -> Option<AgentId> {
    at(&agent_steps(orch, run).await, 0, 1).agent_id
}

/// `FEAT-3` (its seeded run cancelled) enqueued on the driven target and claimed to its first
/// gate. Answers the run.
pub(super) async fn driven_at_its_first_gate<O: Orchestrate>(orch: &O) -> RunId {
    free_feat_3(orch).await;
    let run = orch
        .enqueue_driven(ids::HTUI_FEAT_3)
        .await
        .expect("the driven target is runnable in tests");
    assert_eq!(
        claimed_rest(orch, run).await.run,
        RunStatus::AwaitingApproval,
        "`prd` is gated"
    );
    assert!(run_of(orch, run).await.is_driven());
    run
}

/// `ANA-2` started here and parked at its first gate, then cancelled so `FEAT-3`'s driven run
/// overlaps nothing. Answers the run.
pub(super) async fn local_then_cancelled<O: Orchestrate>(orch: &O) -> RunId {
    let (local, rest) = start(orch, ids::HTUI_ANA_2).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "`research` is gated");
    assert!(!run_of(orch, local).await.is_driven());
    orch.dispatch(Command::CancelRun { run: local })
        .await
        .expect("the parked local run is cancellable");
    local
}

/// The driven target's probe: the child box is `linux` on `riscv64` with one tool, `childtool`.
pub(super) async fn probe_child<O: Orchestrate>(orch: &O) {
    let (child, target) = orch.driven().await;
    let at = orch.clock().now();
    orch.store()
        .record_target_probe(&htui_core::model::TargetProbe {
            target,
            at,
            by: ids::BOX,
            outcome: htui_core::model::TargetProbeOutcome::Probed {
                child: htui_core::model::BoxProbe {
                    box_id: child,
                    os_version: "child os 1".to_owned(),
                    cpu: "child cpu".to_owned(),
                    ram_mb: Some(2_048),
                    gpu_present: false,
                    gpu_vendor: None,
                    tools: vec![htui_core::model::ProbedTool {
                        name: "childtool".to_owned(),
                        version: "9.1".to_owned(),
                        path: "/usr/bin/childtool".to_owned(),
                    }],
                    probed_tags: Vec::new(),
                    htui_version: "9.9.9".to_owned(),
                    spec_digest: "a".repeat(64),
                    probed_at: at,
                },
                os_family: htui_core::model::OsFamily::Linux,
                arch: "riscv64".to_owned(),
                image_digest: Some(format!("sha256:{}", "b".repeat(64))),
            },
        })
        .await
        .expect("the driven target takes a probe");
}

/// `on`'s profile as the prompt's `box` section renders it, the hostname line left out (a prefix
/// of the shown form too).
pub(super) async fn box_section<O: Orchestrate>(orch: &O, on: htui_core::model::BoxId) -> String {
    let profile = orch
        .store()
        .box_profile(on)
        .await
        .expect("MemStore never fails a read")
        .expect("the box has a profile");
    htui_core::prompt::render::box_profile(
        &profile,
        htui_core::prompt::render::HostnameLine::Omitted,
    )
    .content
}

/// MOD-44 P47: a driven run's stage 1 reads the child box's `agent_box` rows: an agent switched
/// off there and enabled here is skipped, and one enabled there and absent here is chosen.
pub(super) async fn a_driven_runs_selection_reads_the_child_boxs_agent_rows<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    claude_then_agy(&orch);
    let (child, _) = orch.driven().await;
    agent_row(&orch, ids::AGENT_CLAUDE, ids::BOX, true).await;
    agent_row(&orch, ids::AGENT_CLAUDE, child, false).await;
    agent_row(&orch, ids::AGENT_AGY, child, true).await;
    let run = driven_at_its_first_gate(&orch).await;
    assert_eq!(
        first_agent(&orch, run).await,
        Some(ids::AGENT_AGY),
        "claude is switched off on the child"
    );
    let notes = substitution_notes(&orch, ids::HTUI_FEAT_3).await;
    let [note] = notes.as_slice() else {
        panic!("one substitution note: {notes:?}");
    };
    assert!(note.contains("skipped claude"), "{note}");
}

/// MOD-44 P47: a local run's stage 1 still reads this box's rows, a driven run beside it the
/// child's: one set of rows, two choices.
pub(super) async fn a_local_runs_selection_reads_this_box_beside_a_driven_one<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    claude_then_agy(&orch);
    let (child, _) = orch.driven().await;
    agent_row(&orch, ids::AGENT_CLAUDE, ids::BOX, false).await;
    agent_row(&orch, ids::AGENT_CLAUDE, child, true).await;
    agent_row(&orch, ids::AGENT_AGY, child, false).await;
    let local = local_then_cancelled(&orch).await;
    assert_eq!(
        first_agent(&orch, local).await,
        Some(ids::AGENT_AGY),
        "claude is switched off here"
    );
    let driven = driven_at_its_first_gate(&orch).await;
    assert_eq!(
        first_agent(&orch, driven).await,
        Some(ids::AGENT_CLAUDE),
        "on the child claude is on and agy off"
    );
}

/// MOD-44 P47: a v1 driven run's resume re-resolves its live graph against the child's rows:
/// `prd` with no named candidate resolves on rung 3 to the one agent enabled on the child (`agy`,
/// which names a default model; none is enabled here), so the live graph compares and the walk
/// goes on without a note.
pub(super) async fn a_driven_runs_resume_resolves_against_the_childs_rows<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (child, _) = orch.driven().await;
    agent_row(&orch, ids::AGENT_AGY, child, true).await;
    // Frozen on the candidate rung 3 answers, so the live graph hashes as the snapshot did.
    orch.with_candidates("prd", vec![(ids::AGENT_AGY, "gemini-3.7-flash-high")]);
    let run = driven_at_its_first_gate(&orch).await;
    rewrite_as_v1(orch.store(), run).await;
    approve_without_walking(&orch, run, ids::HTUI_FEAT_3).await;
    orch.with_candidates("prd", Vec::new());

    let resumed = orch.resume(run).await.expect("the run is readable");
    assert!(matches!(resumed, Resume::Walked(_)), "{resumed:?}");
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        !notes
            .iter()
            .any(|body| body.starts_with("live graph not comparable")
                || body.starts_with("topology mismatch")),
        "the live graph resolved on the child: {notes:?}"
    );
}

/// MOD-44 P48: a driven run's prompt describes the child box (its `os`, its tools); a local
/// run's describes this box, with no profile read.
pub(super) async fn a_driven_runs_prompt_describes_the_child_box<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    probe_child(&orch).await;
    let (child, _) = orch.driven().await;
    let (here, there) = (
        box_section(&orch, ids::BOX).await,
        box_section(&orch, child).await,
    );
    assert!(there.contains("os: linux child os 1 (riscv64)"), "{there}");
    assert!(there.contains("tools: childtool 9.1"), "{there}");

    let local = local_then_cancelled(&orch).await;
    let text = prompt_text(&orch, at(&agent_steps(&orch, local).await, 0, 1).id).await;
    assert!(text.contains(&here), "this box: {text}");
    assert!(!text.contains("childtool"), "{text}");
    assert_eq!(orch.box_profile_reads(), 0, "a local run reads no profile");

    let driven = driven_at_its_first_gate(&orch).await;
    let text = prompt_text(&orch, at(&agent_steps(&orch, driven).await, 0, 1).id).await;
    assert!(text.contains(&there), "the child box: {text}");
    assert!(
        orch.box_profile_reads() > 0,
        "the driven run read the child's"
    );
}

/// MOD-44 P48, M2 P29a: a driven session's tools are scoped to this box (its `command_run` rows,
/// class limits and notes) and work on the child (`box_profile`'s subject); a local session's
/// work on this box.
pub(super) async fn a_driven_sessions_tools_describe_the_child_box<H: CaseHarness>(harness: &H) {
    let host = Arc::new(crate::fake::FakeToolHost::default());
    let orch = harness.fresh().hosted_by(Arc::clone(&host));
    let (child, _) = orch.driven().await;
    let local = local_then_cancelled(&orch).await;
    let driven = driven_at_its_first_gate(&orch).await;
    let opened = host.opened();
    let of = |run: RunId| {
        opened
            .iter()
            .filter(|scope| scope.run_id == run)
            .map(|scope| (scope.box_id, scope.work_box_id))
            .collect::<Vec<_>>()
    };
    let (local, driven) = (of(local), of(driven));
    assert!(!local.is_empty() && !driven.is_empty(), "{opened:?}");
    assert!(
        local.iter().all(|pair| *pair == (ids::BOX, ids::BOX)),
        "{local:?}"
    );
    assert!(
        driven.iter().all(|pair| *pair == (ids::BOX, child)),
        "{driven:?}"
    );
}

/// MOD-44 P47: what stays on the driver: a driven run's notes are written by this box and its
/// lease is held here.
pub(super) async fn a_driven_runs_notes_and_lease_name_this_box<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    claude_then_agy(&orch);
    let (child, _) = orch.driven().await;
    agent_row(&orch, ids::AGENT_CLAUDE, child, false).await;
    let run = driven_at_its_first_gate(&orch).await;
    answer(&orch, run, GateAnswer::Approved).await;
    let notes = orch
        .store()
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert!(!notes.is_empty(), "stage 1 noted its substitution");
    assert!(
        notes.iter().all(|note| note.box_id == Some(ids::BOX)),
        "{notes:?}"
    );
    let row = run_of(&orch, run).await;
    assert_eq!(row.target_box_id, child);
    assert_eq!(row.executing_box_id, Some(ids::BOX));
    assert_eq!(row.lease_box_id, Some(ids::BOX), "{row:?}");
}
