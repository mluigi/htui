//! `resume`: the runs it walks on, parks or refuses, and the graph or persona changes it meets.

use super::*;

/// Plan D81 on the resume path: `touched_paths` edited after `StartRun` to name a repo the
/// project does not carry is a rule about starting a run, so the live graph is not
/// comparable and the **v1** run walks its snapshot, with the note that says so (MOD-138 D5:
/// only a v1 run resolves the live graph).
#[tokio::test]
async fn resume_walks_a_run_whose_touched_paths_name_an_unknown_repo() {
    let harness = Harness::new().await;
    let (run, _) = started(&harness).await;
    crate::fake::rewrite_as_v1(&harness.orch.store, run).await;
    let item = harness.orch.item(ids::HTUI_FEAT_3).await;
    harness
        .orch
        .store
        .update_item(
            item.id,
            item.version,
            ItemPatch {
                touched_paths: Some(vec!["web:src/**".to_owned()]),
                author_id: item.created_by,
                reason: "a qualifier no repo carries".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");

    let resumed = harness
        .resume(run)
        .await
        .expect("the run walks its snapshot");
    assert!(matches!(resumed, Resume::Walked(_)), "{resumed:?}");
    let notes = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert!(
        notes
            .iter()
            .any(|note| note.body.contains("live graph not comparable")
                && note.body.contains("`web`")),
        "{notes:?}"
    );
}

/// `FEAT-3`'s live `implement` phase, edited through `replace_graph`.
async fn edit_live_implement(harness: &Harness, edit: impl FnOnce(&mut StepGraphPhase)) {
    let store = &harness.orch.store;
    let graph = store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .expect("FEAT-3 resolves")
        .graph
        .id;
    let mut body = store
        .graph_body(graph)
        .await
        .expect("MemStore never fails a read")
        .expect("FEAT-3's graph is there");
    edit(
        &mut body
            .nodes
            .iter_mut()
            .find(|node| node.phase.name == "implement")
            .expect("the graph has an `implement` phase")
            .phase,
    );
    let revision = body.graph.revision;
    let outcome = store
        .replace_graph(graph, revision, body)
        .await
        .expect("the store takes the edited phase");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
}

/// The `live graph not comparable` note of `FEAT-3` holding `needle`, after `run` resumed
/// `Walked`.
async fn assert_walked_with_note(harness: &Harness, run: htui_core::model::RunId, needle: &str) {
    let resumed = harness
        .resume(run)
        .await
        .expect("the run walks its snapshot");
    assert!(matches!(resumed, Resume::Walked(_)), "{resumed:?}");
    let notes = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert!(
        notes
            .iter()
            .any(|note| note.body.contains("live graph not comparable")
                && note.body.contains(needle)),
        "{needle}: {notes:?}"
    );
}

/// MOD-145 P11 (C30) on the resume path: a v1 run whose live graph now has a `needs_repo`
/// phase on a repo-less project is a run-start rule, so it walks its snapshot with a note
/// instead of failing the resume.
#[tokio::test]
async fn resume_window_walks_a_v1_run_whose_live_graph_needs_a_repo() {
    let harness = Harness::new().await;
    let (run, _) = started(&harness).await;
    crate::fake::rewrite_as_v1(&harness.orch.store, run).await;
    edit_live_implement(&harness, |phase| phase.needs_repo = true).await;
    assert_walked_with_note(&harness, run, "`implement` needs a repo").await;
}

/// MOD-145 P11 (C30): the folder refusals are run-start rules too; a v1 run over a folder
/// whose live `implement` turned `shared_serialized` walks its snapshot with a note.
#[tokio::test]
async fn resume_window_walks_a_v1_run_whose_live_graph_cannot_run_over_its_folder() {
    let harness = Harness::new().await;
    harness
        .orch
        .store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "notes".to_owned(),
            remote_url: None,
            default_branch: None,
            is_primary: true,
            vcs: htui_core::model::Vcs::Folder,
        })
        .await
        .expect("the demo project has no repo yet");
    let (run, _) = started(&harness).await;
    crate::fake::rewrite_as_v1(&harness.orch.store, run).await;
    edit_live_implement(&harness, |phase| {
        phase.isolation = Some(htui_core::model::Isolation::SharedSerialized);
    })
    .await;
    assert_walked_with_note(&harness, run, "`notes` is a plain folder").await;
}

/// Plan D130 (review L3): a lease that cannot be taken is `LeaseHeld` only when another
/// orchestrator's lease is live. A `queued` run (never claimed) and a finished one are not
/// held by anyone; `resume` names their status instead, as every other status refusal does.
#[tokio::test]
async fn resume_on_a_run_no_lease_is_taken_for_names_its_status() {
    let harness = Harness::new().await;
    let refused = harness
        .resume(ids::RUN_2)
        .await
        .expect_err("a queued run has no lease to take");
    assert!(
        matches!(
            refused,
            EngineError::RunStatus {
                run,
                status: RunStatus::Queued,
                expected: "running | awaiting_approval",
            } if run == ids::RUN_2
        ),
        "{refused}"
    );

    let refused = harness
        .resume(ids::RUN_3)
        .await
        .expect_err("a finished run has no lease to take");
    assert!(
        matches!(
            refused,
            EngineError::RunStatus {
                run,
                status: RunStatus::Done,
                expected: "running | awaiting_approval",
            } if run == ids::RUN_3
        ),
        "{refused}"
    );
}

/// Plan D130's third branch: a `running` run whose lease a stranger held and let lapse, but
/// that executes on another box, cannot be taken here either. That is not `LeaseHeld`, since
/// no one holds the lease; the refusal names the status and the box rule instead. The engine
/// is this harness's, on a box the run does not execute on.
#[tokio::test]
async fn resume_on_another_box_s_run_with_a_lapsed_lease_is_not_lease_held() {
    let harness = Harness::new().await;
    let (run, _) = started(&harness).await;
    let now = harness.orch.clock.now();
    assert!(
        harness
            .orch
            .store
            .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, now)
            .await
            .expect("MemStore takes the move")
    );
    let adopted = harness
        .orch
        .store
        .adopt_runs(ids::BOX, uuid::Uuid::now_v7(), TimeDelta::zero())
        .await
        .expect("MemStore adopts");
    assert_eq!(
        adopted.len(),
        1,
        "a stranger holds a lease that lapses at once"
    );
    let before = harness.orch.steps(run).await;

    let graphs = harness.orch.graphs();
    let driver =
        |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| harness.orch.driver_for_key(key);
    let scrubber = crate::secrets::RunSecrets::new(harness.orch.secret_source());
    let mut parts = super::super::fake_parts(&harness.orch, &graphs, &driver, &scrubber)
        .await
        .expect("the harness has a box");
    parts.box_id = htui_core::model::BoxId::new();
    let engine = super::super::Engine::new(parts);

    let refused = engine
        .resume(run)
        .await
        .expect_err("the run executes on another box");
    assert!(
        matches!(
            refused,
            EngineError::RunStatus {
                run: named,
                status: RunStatus::Running,
                expected: "running | awaiting_approval, executing on this box",
            } if named == run
        ),
        "{refused}"
    );
    assert_eq!(harness.orch.steps(run).await, before, "nothing was walked");
}

/// MOD-40 blueprint B26: a live lease another process holds is `LeaseHeld` whatever this
/// process's clock says. The engine's clock is two days ahead of the store's, so the old
/// check (`lease_expires_at > self.now()`) read the stranger's one-day lease as lapsed and
/// answered `RunStatus`; the store refused the take, and the run executes here, so the
/// lease is held.
#[tokio::test]
async fn a_skewed_engine_still_names_a_live_lease_held() {
    let harness = Harness::new().await;
    let (run, _) = started(&harness).await;
    let other = a_live_stranger(&harness, run).await;
    let before = other.orch.run(run).await;
    let skewed = crate::fake::TestClock::at(other.orch.clock.now() + TimeDelta::days(2));

    let graphs = other.orch.graphs();
    let driver =
        |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| other.orch.driver_for_key(key);
    let scrubber = crate::secrets::RunSecrets::new(other.orch.secret_source());
    let mut parts = super::super::fake_parts(&other.orch, &graphs, &driver, &scrubber)
        .await
        .expect("the harness has a box");
    parts.clock = &skewed;
    let engine = super::super::Engine::new(parts);

    let refused = engine
        .take_lease(run)
        .await
        .expect_err("the first process's lease is live by the store's clock");
    assert!(
        matches!(refused, EngineError::LeaseHeld { run: named } if named == run),
        "{refused}"
    );
    assert_eq!(
        other.orch.run(run).await,
        before,
        "the refused take wrote nothing"
    );
}

/// Blueprint A-1: `resume` takes the lease before it resolves or walks, so a run a live
/// stranger holds is refused and nothing is advanced.
#[tokio::test]
async fn resume_refuses_a_run_a_live_stranger_holds() {
    let harness = Harness::new().await;
    let (run, _) = started(&harness).await;
    let now = harness.orch.clock.now();
    assert!(
        harness
            .orch
            .store
            .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, now)
            .await
            .expect("MemStore takes the move")
    );
    let adopted = harness
        .orch
        .store
        .adopt_runs(ids::BOX, uuid::Uuid::now_v7(), TimeDelta::days(1))
        .await
        .expect("MemStore adopts");
    assert_eq!(adopted.len(), 1, "the released lease is adoptable at once");
    let before = harness.orch.steps(run).await;

    let refused = harness
        .resume(run)
        .await
        .expect_err("a live lease elsewhere");
    assert!(
        matches!(refused, EngineError::LeaseHeld { run: held } if held == run),
        "{refused}"
    );
    assert_eq!(harness.orch.steps(run).await, before, "nothing was walked");
}

/// Plan D87: a walk that rests parked releases the lease (`lease_expires_at = now`), and an
/// answer from the same process takes it back and walks on.
#[tokio::test]
async fn a_parked_walk_releases_its_lease_and_the_answer_takes_it_back() {
    let harness = Harness::new().await;
    let (run, prd) = started(&harness).await;
    let now = harness.orch.clock.now();
    assert_eq!(harness.orch.run(run).await.lease_expires_at, Some(now));

    let CommandOutcome::Answered { rest } = harness
        .dispatch(Command::AnswerGate {
            run,
            step: prd,
            answer: GateAnswer::Approved,
        })
        .await
        .expect("our own released lease is ours to take")
    else {
        panic!("`AnswerGate` answers `Answered`");
    };
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "parked at `plan`");
    assert_eq!(
        harness.orch.run(run).await.lease_expires_at,
        Some(harness.orch.clock.now()),
        "and released again at that park"
    );
}

/// The parked run's released lease, taken back by this harness's owner for a day, and a second
/// process over the same store (plan D118) to meet it — a live lease it does not hold.
async fn a_live_stranger(harness: &Harness, run: htui_core::model::RunId) -> Harness {
    assert!(
        harness
            .orch
            .store
            .take_lease(run, ids::BOX, harness.orch.owner(), TimeDelta::days(1))
            .await
            .expect("MemStore takes the lease"),
        "the first process takes its released lease back, for a day"
    );
    Harness {
        orch: harness.orch.restarted(),
    }
}

/// Plan D108 on the three unpark commands `AnswerGate`'s case does not reach: `RetryStep` on
/// one step, `RetryStep` on a group member (plan D65's `retry_group`) and `SelectFanout` all
/// meet a live lease another process holds after their pure guard and **before** their first
/// write — `LeaseHeld`, and no row moved.
#[tokio::test]
async fn retry_and_select_meet_a_live_lease_before_their_first_write() {
    let harness = Harness::new().await;
    let (run, prd) = started(&harness).await;
    let other = a_live_stranger(&harness, run).await;
    let before = harness.orch.steps(run).await;
    let refused = other
        .dispatch(Command::RetryStep { run, step: prd })
        .await
        .expect_err("a live lease elsewhere");
    assert!(
        matches!(refused, EngineError::LeaseHeld { run: held } if held == run),
        "{refused}"
    );
    assert_eq!(
        harness.orch.steps(run).await,
        before,
        "retry_step: no `answer_gate(Retried)`, no new attempt"
    );
    assert_eq!(
        harness.orch.run(run).await.status,
        RunStatus::AwaitingApproval
    );

    let harness = Harness::new().await;
    let (run, [first, second]) = parked_group(&harness).await;
    let other = a_live_stranger(&harness, run).await;
    let before = harness.orch.steps(run).await;
    let refused = other
        .dispatch(Command::RetryStep { run, step: second })
        .await
        .expect_err("a live lease elsewhere");
    assert!(
        matches!(refused, EngineError::LeaseHeld { run: held } if held == run),
        "{refused}"
    );
    assert_eq!(
        harness.orch.steps(run).await,
        before,
        "retry_group: the slot is not retired and no group is admitted"
    );

    let refused = other
        .dispatch(Command::SelectFanout {
            run,
            position: 0,
            attempt: 1,
            winner: first,
        })
        .await
        .expect_err("a live lease elsewhere");
    assert!(
        matches!(refused, EngineError::LeaseHeld { run: held } if held == run),
        "{refused}"
    );
    assert_eq!(
        harness.orch.steps(run).await,
        before,
        "select_fanout: no winner `selected`, no loser superseded"
    );
    assert_eq!(
        harness.orch.run(run).await.status,
        RunStatus::AwaitingApproval,
        "and the run was not unparked"
    );
}

/// Plan D87 on the same three commands: each takes the lease (`now + ttl`), walks its tail
/// under it, and gives it back (`lease_expires_at = now`) when the tail parks again.
#[tokio::test]
async fn a_retry_or_a_select_that_parks_releases_its_lease() {
    let harness = Harness::new().await;
    let (run, prd) = started(&harness).await;
    let CommandOutcome::Retried { rest, .. } = harness
        .dispatch(Command::RetryStep { run, step: prd })
        .await
        .expect("`retry_limit = 1` permits a second attempt")
    else {
        panic!("`RetryStep` answers `Retried`");
    };
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    assert_eq!(
        harness.orch.run(run).await.lease_expires_at,
        Some(harness.orch.clock.now()),
        "retry_step: released at the park"
    );

    let harness = Harness::new().await;
    let (run, [_, second]) = parked_group(&harness).await;
    let CommandOutcome::Retried { rest, .. } = harness
        .dispatch(Command::RetryStep { run, step: second })
        .await
        .expect("a parked group retries as a whole")
    else {
        panic!("`RetryStep` answers `Retried`");
    };
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    assert_eq!(
        harness.orch.run(run).await.lease_expires_at,
        Some(harness.orch.clock.now()),
        "retry_group: released at the park"
    );

    let harness = Harness::new().await;
    let (run, [first, _]) = parked_group(&harness).await;
    let CommandOutcome::Selected { rest } = harness
        .dispatch(Command::SelectFanout {
            run,
            position: 0,
            attempt: 1,
            winner: first,
        })
        .await
        .expect("a human selects the parked group's winner")
    else {
        panic!("`SelectFanout` answers `Selected`");
    };
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "the walk went on to `plan` and parked at its gate"
    );
    assert_eq!(
        harness.orch.run(run).await.lease_expires_at,
        Some(harness.orch.clock.now()),
        "select_fanout: released at the park"
    );
}

/// ANA-2 `:639` lists "spawn failure" beside driver error and deadline, with **no cell in
/// §4.2's gate table** — so a session that never opened is not a settle outcome and must not
/// be parked for a human by `always`. There is no artefact to approve and no session to read.
#[tokio::test]
async fn a_spawn_failure_fails_the_step_even_under_an_always_gate() {
    let harness = Harness::new().await;
    harness.orch.script(
        "plan",
        1,
        ScriptedStep::refusing_to_start("no `claude` on PATH"),
    );
    let (run, prd) = started(&harness).await;
    assert_eq!(
        snapshot_of(&harness, run).await.phases[1].gate_effective,
        Gate::Always,
        "the seeded `plan` phase gates `always`, which is the cell that would park a failure"
    );

    let refused = harness
        .dispatch(Command::AnswerGate {
            run,
            step: prd,
            answer: GateAnswer::Approved,
        })
        .await
        .expect_err("the driver refused to start");
    assert!(
        matches!(
            &refused,
            EngineError::Driver(DriverError::Spawn(why)) if why.contains("no `claude` on PATH")
        ),
        "{refused}"
    );

    let steps = harness.orch.steps(run).await;
    let live = steps
        .iter()
        .find(|step| step.position == 1)
        .expect("the walk admitted `plan` before the driver refused");
    assert_eq!(
        live.status,
        StepStatus::Failed,
        "`always` parks a settle, not a spawn failure (ANA-2 `:639`)"
    );
    assert_ne!(
        live.status,
        StepStatus::AwaitingApproval,
        "there is no artefact to approve and no session to read"
    );
    let row = harness.orch.run(run).await;
    assert_eq!(row.status, RunStatus::Failed);
    assert_eq!(
        row.failure.as_deref(),
        Some("agent spawn failed: no `claude` on PATH")
    );
}

/// A terminal run has nothing to retry onto: §6.2's `retry` needs a run a human can still
/// influence, and `command::retry_enabled` deliberately does not check it (`command.rs:266-268`
/// names the check as the engine's, at dispatch). Without it the guard passes on a `failed`
/// run, `unpark` writes nothing, stage 1 creates an orphan `pending` step under a run that will
/// never walk again, and `CommandOutcome::Retried` reports success.
#[tokio::test]
async fn retry_on_a_terminal_run_is_refused_and_writes_nothing() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;

    // A kind nothing in the graph produces: the run fails at stage 3 and the step is `failed`
    // at attempt 1, which is exactly the pair `retry_enabled` admits.
    let graph = harness
        .orch
        .store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .expect("FEAT-3 resolves to the `feature` graph");
    let prd = &graph.phases[0].phase;
    harness
        .orch
        .store
        .update_phase(
            prd.id,
            prd.updated_at,
            PhasePatch {
                input_kinds: Some(vec!["spec".to_owned()]),
                ..PhasePatch::default()
            },
        )
        .await
        .expect("the phase exists");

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
    assert_eq!(rest.run, RunStatus::Failed);

    let before = without_capture(harness.orch.steps(run).await);
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].status, StepStatus::Failed);
    assert_eq!((before[0].position, before[0].attempt), (0, 1));

    let refused = harness
        .dispatch(Command::RetryStep {
            run,
            step: before[0].id,
        })
        .await
        .expect_err("a terminal run cannot be retried");
    assert!(
        matches!(
            &refused,
            EngineError::RunStatus {
                status: RunStatus::Failed,
                expected: "running | awaiting_approval",
                ..
            }
        ),
        "{refused}"
    );

    let after = without_capture(harness.orch.steps(run).await);
    assert_eq!(
        after
            .iter()
            .map(|step| (step.position, step.attempt, step.status))
            .collect::<Vec<_>>(),
        before
            .iter()
            .map(|step| (step.position, step.attempt, step.status))
            .collect::<Vec<_>>(),
        "the refusal writes nothing: no orphan `pending` step at (0,2)"
    );
    assert_eq!(harness.orch.run(run).await.status, RunStatus::Failed);
}

/// ANA-2 §12 criterion 2 (`:2088`): a live run reads its snapshot, never the graph.
#[tokio::test]
async fn a_live_run_ignores_a_gate_edit() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;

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

    harness
        .repoint(ids::HTUI_FEAT_3, |phase| phase.gate = Gate::Never)
        .await;

    // Every remaining position still parks, because the run walks the snapshot it was created
    // with and that snapshot says `always`.
    for position in 1..4 {
        let steps = harness.orch.steps(run).await;
        let step = steps
            .iter()
            .find(|step| step.status == StepStatus::AwaitingApproval)
            .expect("a parked step");
        harness
            .dispatch(Command::AnswerGate {
                run,
                step: step.id,
                answer: GateAnswer::Approved,
            })
            .await
            .expect("the artefact is there");
        let steps = harness.orch.steps(run).await;
        assert!(
            steps.iter().any(
                |step| step.position == position && step.status == StepStatus::AwaitingApproval
            ),
            "position {position} parked despite the live graph saying `never`"
        );
    }
}

/// `FEAT-3` started and parked at `prd`, then `prd`'s `input_kinds` edited, so the live
/// graph's topology digest no longer matches the run's snapshot (ANA-2 §12 criterion 3). The
/// run is rewritten as **v1** first (MOD-138 D5): a v2 run never reads the live graph.
async fn parked_run_with_a_moved_graph() -> (Harness, htui_core::model::RunId) {
    let harness = Harness::new().await;
    let (run, _) = started(&harness).await;
    crate::fake::rewrite_as_v1(&harness.orch.store, run).await;
    move_prd_input_kinds(&harness).await;
    (harness, run)
}

/// Edits `FEAT-3`'s live `prd` phase's `input_kinds`, which moves both topology digests.
async fn move_prd_input_kinds(harness: &Harness) {
    // `input_kinds` is one of `PhasePatch`'s six, and it is a `SnapshotPhase` field, so
    // editing it moves the topology digest — which is the whole content of criterion 3.
    let graph = harness
        .orch
        .store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .expect("FEAT-3 resolves");
    let prd = &graph.phases[0].phase;
    harness
        .orch
        .store
        .update_phase(
            prd.id,
            prd.updated_at,
            PhasePatch {
                input_kinds: Some(vec!["spec".to_owned()]),
                ..PhasePatch::default()
            },
        )
        .await
        .expect("the phase exists");
}

/// ANA-2 §12 criterion 3 (`:2090`): the graph moved under a parked run.
#[tokio::test]
async fn a_topology_mismatch_parks_on_resume() {
    let (harness, run) = parked_run_with_a_moved_graph().await;

    let before = harness.orch.steps(run).await;
    let resumed = harness.resume(run).await.expect("the run is readable");
    let Resume::TopologyChanged { snapshot, live, .. } = resumed else {
        panic!("the live graph moved, so the digests differ: {resumed:?}");
    };
    assert_ne!(snapshot, live);
    assert_eq!(
        harness.orch.steps(run).await.len(),
        before.len(),
        "the walk is not advanced"
    );
    assert_eq!(
        harness.orch.run(run).await.lease_expires_at,
        Some(harness.orch.clock.now()),
        "blueprint A-1: the lease `resume` took is given back, since nothing walks"
    );
    let notes = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert!(
        notes
            .iter()
            .any(|note| note.body.contains("topology mismatch")),
        "{notes:?}"
    );

    // An unedited v1 run resumes into the walk instead.
    let harness = Harness::new().await;
    harness.free_feat_3().await;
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
    crate::fake::rewrite_as_v1(&harness.orch.store, run).await;
    assert!(matches!(
        harness.resume(run).await.expect("the run is readable"),
        Resume::Walked(_)
    ));
}

/// MOD-138 D5, the v2 twin of `a_topology_mismatch_parks_on_resume`: a v2 run is pinned, so
/// the same live edit is never read. `resume` walks, and no `topology mismatch` note is
/// written.
#[tokio::test]
async fn a_v2_run_on_a_moved_graph_walks_on() {
    let harness = Harness::new().await;
    let (run, _) = started(&harness).await;
    assert_eq!(snapshot_of(&harness, run).await.v, GraphSnapshot::V);
    move_prd_input_kinds(&harness).await;

    let resumed = harness.resume(run).await.expect("the run is readable");
    assert!(matches!(resumed, Resume::Walked(_)), "{resumed:?}");
    let notes = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert!(
        !notes
            .iter()
            .any(|note| note.body.contains("topology mismatch")),
        "{notes:?}"
    );
}

/// MOD-138 D5, the v2 twin of `rebinding_a_phase_persona_parks_a_resumed_run`'s first half:
/// a phase's persona rebound under a v2 run does not reach it, and it walks on.
#[tokio::test]
async fn rebinding_a_phase_persona_under_a_v2_run_walks_on() {
    let harness = Harness::new().await;
    bind_persona(
        &harness.orch,
        ids::HTUI_FEAT_3,
        "plan",
        ids::PERSONA_REVIEWER,
    )
    .await;
    let (run, _) = started(&harness).await;
    bind_persona(
        &harness.orch,
        ids::HTUI_FEAT_3,
        "plan",
        ids::PERSONA_ARCHITECT,
    )
    .await;
    let resumed = harness.resume(run).await.expect("the run is readable");
    assert!(
        matches!(resumed, Resume::Walked(_)),
        "a v2 run walks its own snapshot: {resumed:?}"
    );
    assert_eq!(
        snapshot_of(&harness, run).await.phases[1]
            .persona
            .as_deref(),
        Some("reviewer"),
        "the frozen binding is the one the run walks"
    );
}

/// MOD-138 D5, the v2 twin of `resume_walks_a_run_whose_touched_paths_name_an_unknown_repo`:
/// a v2 run never resolves the live graph, so the start-time rule is not met at all and no
/// `live graph not comparable` note is written.
#[tokio::test]
async fn a_v2_run_whose_touched_paths_name_an_unknown_repo_walks_without_a_note() {
    let harness = Harness::new().await;
    let (run, _) = started(&harness).await;
    let item = harness.orch.item(ids::HTUI_FEAT_3).await;
    harness
        .orch
        .store
        .update_item(
            item.id,
            item.version,
            ItemPatch {
                touched_paths: Some(vec!["web:src/**".to_owned()]),
                author_id: item.created_by,
                reason: "a qualifier no repo carries".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");

    let resumed = harness.resume(run).await.expect("the run walks");
    assert!(matches!(resumed, Resume::Walked(_)), "{resumed:?}");
    let notes = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert!(
        !notes
            .iter()
            .any(|note| note.body.contains("live graph not comparable")),
        "{notes:?}"
    );
}

/// MOD-138 D4, D5 (plan risk row 1), M2 D11: an unedited v1 run's phase-only (v1) digest
/// equals the live graph's v1 digest, so it resumes `Walked`, is driven through its next gate,
/// and resumes `Walked` again, with no topology note anywhere.
#[tokio::test]
async fn a_v1_run_on_an_unchanged_graph_walks() {
    let harness = Harness::new().await;
    let (run, prd) = started(&harness).await;
    crate::fake::rewrite_as_v1(&harness.orch.store, run).await;
    let lifted = crate::command::snapshot_of(&harness.orch.run(run).await)
        .expect("a v1 snapshot decodes, lifted");
    assert_eq!(lifted.v, GraphSnapshot::V1);
    assert!(!lifted.edges.is_empty(), "the lift gave it default edges");

    let resumed = harness.resume(run).await.expect("the run is readable");
    assert!(
        matches!(
            resumed,
            Resume::Walked(crate::command::Rest {
                run: RunStatus::AwaitingApproval,
                position: Some(0),
                ..
            })
        ),
        "{resumed:?}"
    );
    harness
        .dispatch(Command::AnswerGate {
            run,
            step: prd,
            answer: GateAnswer::Approved,
        })
        .await
        .expect("the artefact is there");
    let resumed = harness.resume(run).await.expect("the run is readable");
    assert!(
        matches!(
            resumed,
            Resume::Walked(crate::command::Rest {
                run: RunStatus::AwaitingApproval,
                position: Some(1),
                ..
            })
        ),
        "the v1 run walked its snapshot to `plan`'s gate: {resumed:?}"
    );
    assert_eq!(snapshot_of(&harness, run).await.v, GraphSnapshot::V1);
    let notes = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert!(
        !notes
            .iter()
            .any(|note| note.body.contains("topology mismatch")),
        "{notes:?}"
    );
}

/// Turns `FEAT-3`'s live `prd` phase into a palette phase through `replace_graph`, dropping
/// its edges (a palette node has none, MOD-137 rule e): a graph the store takes and M1's
/// resolve refuses as not yet runnable (MOD-138 D6(b)).
async fn plant_palette_prd(harness: &Harness) {
    let graph = harness
        .orch
        .store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .expect("FEAT-3 resolves")
        .graph
        .id;
    let mut body = harness
        .orch
        .store
        .graph_body(graph)
        .await
        .expect("MemStore never fails a read")
        .expect("FEAT-3's graph is there");
    let prd = body
        .nodes
        .iter()
        .find(|node| node.phase.name == "prd")
        .map(|node| node.phase.id)
        .expect("the graph has a `prd` phase");
    for node in &mut body.nodes {
        if node.phase.id == prd {
            node.phase.palette = true;
        }
    }
    body.edges.retain(|edge| edge.from != prd && edge.to != prd);
    let revision = body.graph.revision;
    let outcome = harness
        .orch
        .store
        .replace_graph(graph, revision, body)
        .await
        .expect("the store takes a palette node with no edges");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
}

/// MOD-138 blueprint A6: a v1 run frozen before the upgrade on a graph that already had a
/// palette phase. A pre-MOD-138 snapshot never recorded `palette`, so the run's phases are
/// the live ones without it; the live graph M1 refuses (D6(b)) is compared on the v1
/// phase-only digest, which matches, and the run walks on twice with no topology note.
#[tokio::test]
async fn a_v1_run_on_a_graph_that_already_had_a_palette_phase_walks_on() {
    let harness = Harness::new().await;
    let (run, prd) = started(&harness).await;
    crate::fake::rewrite_as_v1(&harness.orch.store, run).await;
    plant_palette_prd(&harness).await;

    let resumed = harness.resume(run).await.expect("the run is readable");
    assert!(
        matches!(
            resumed,
            Resume::Walked(crate::command::Rest {
                run: RunStatus::AwaitingApproval,
                position: Some(0),
                ..
            })
        ),
        "a v1 run is not stranded by a palette phase it always walked by position: \
             {resumed:?}"
    );
    harness
        .dispatch(Command::AnswerGate {
            run,
            step: prd,
            answer: GateAnswer::Approved,
        })
        .await
        .expect("the artefact is there");
    let resumed = harness.resume(run).await.expect("the run is readable");
    assert!(
        matches!(
            resumed,
            Resume::Walked(crate::command::Rest {
                run: RunStatus::AwaitingApproval,
                position: Some(1),
                ..
            })
        ),
        "the v1 run walked its snapshot to `plan`'s gate: {resumed:?}"
    );
    let notes = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert!(
        !notes.iter().any(|note| {
            note.body.contains("topology mismatch")
                || note.body.contains("live graph not comparable")
        }),
        "{notes:?}"
    );
}

/// MOD-138 blueprint A6, the other half: the same refused live graph with a phase field
/// edited too parks, and both digests are v1 phase-only ones.
#[tokio::test]
async fn a_v1_run_on_a_palette_graph_whose_phases_moved_parks() {
    let harness = Harness::new().await;
    let (run, _) = started(&harness).await;
    crate::fake::rewrite_as_v1(&harness.orch.store, run).await;
    let stored = snapshot_of(&harness, run).await.topology;
    plant_palette_prd(&harness).await;
    move_prd_input_kinds(&harness).await;

    let resumed = harness.resume(run).await.expect("the run is readable");
    let Resume::TopologyChanged { snapshot, live, .. } = resumed else {
        panic!("the live phases moved: {resumed:?}");
    };
    assert_eq!(snapshot, stored, "the run's own v1 digest");
    assert!(live.starts_with("sha256:"), "{live}");
    assert_ne!(snapshot, live);
}

/// MOD-26 I-4 at stage 3 (B-4): a snapshot whose phase names a persona it does not carry is
/// `StageThree::NoPersona` carrying the typed refusal, whose `Display` is milestone 1's
/// sentence byte for byte (MOD-26 M2 D16, B-15), never a prompt.
#[tokio::test]
async fn a_snapshot_without_its_persona_refuses_at_stage_three() {
    let harness = Harness::new().await;
    let (row, mut snapshot, prd) = skills_prologue(&harness).await;
    snapshot.phases[0].persona = Some("reviewer".to_owned());
    snapshot.personas.clear();
    harness_engine!(harness.orch, engine);

    let refused = engine
        .assemble_prompt(
            &row,
            &snapshot,
            &prd,
            &snapshot.phases[0],
            ids::HTUI_FEAT_3,
            None,
            false,
            None,
        )
        .await
        .expect("no store fault");
    assert!(
        matches!(
            &refused,
            Err(super::super::StageThree::NoPersona(refusal)) if refusal.persona == "reviewer"
        ),
        "{refused:?}"
    );
    let Err(super::super::StageThree::NoPersona(refusal)) = refused else {
        unreachable!("matched above");
    };
    assert_eq!(refusal.to_string(), M1_SENTENCE);
}

/// MOD-26 I-4 end to end (B-5): a claimed run whose snapshot names a persona it lost fails
/// that step before a token, blocks the item and settles — `claim` answers `Ok`, the walk is
/// not aborted, and no driver is ever built.
#[tokio::test]
async fn a_claimed_run_whose_snapshot_lost_its_persona_fails_the_step_and_settles() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let harness = Harness::new().await;
    harness.free_feat_3().await;
    bind_persona(
        &harness.orch,
        ids::HTUI_FEAT_3,
        "prd",
        ids::PERSONA_REVIEWER,
    )
    .await;
    let item = harness.orch.item(ids::HTUI_FEAT_3).await;
    let mut resolved = crate::graph::resolve(
        &harness.orch.store,
        &harness.orch.graphs(),
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        harness.orch.box_id(),
        None,
    )
    .await
    .expect("the bound graph resolves");
    assert_eq!(
        resolved.snapshot.phases[0].persona.as_deref(),
        Some("reviewer"),
        "the freeze named the persona"
    );
    resolved.snapshot.personas.clear();
    let run = htui_core::model::RunId::new();
    harness
        .orch
        .store
        .create_run(htui_core::model::NewRun {
            workspace_id: None,
            id: run,
            project_id: item.project_id,
            item_id: item.id,
            mode: RunMode::Manual,
            target_box_id: harness.orch.box_id(),
            executing_box_id: None,
            started_by: harness.orch.user(),
            graph_snapshot: resolved.snapshot,
            repo_scope: resolved.repo_scope,
            queued_at: harness.orch.clock.now(),
            batch_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("MemStore creates the run");

    let calls = AtomicUsize::new(0);
    let graphs = harness.orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| {
        calls.fetch_add(1, Ordering::SeqCst);
        harness.orch.driver_for_key(key)
    };
    let scrubber = crate::secrets::RunSecrets::new(harness.orch.secret_source());
    let engine = crate::engine::Engine::new(
        crate::engine::fake_parts(&harness.orch, &graphs, &driver, &scrubber)
            .await
            .expect("the harness has a box"),
    );
    let outcome = engine
        .claim(run)
        .await
        .expect("an I-4 refusal settles the run; it is not an engine error");

    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("`claim` answers `Started`, not {outcome:?}");
    };
    assert_eq!(rest.run, RunStatus::Failed);
    assert_eq!(
        rest.failure,
        Some(RunFailure::PromptRefused {
            phase: "prd".to_owned(),
            reason: M1_SENTENCE.to_owned(),
        })
    );
    let steps = without_capture(harness.orch.steps(run).await);
    assert_eq!(steps.len(), 1, "the walk stopped at the refused step");
    assert_eq!(
        (steps[0].status, steps[0].prompt_digest.as_deref()),
        (StepStatus::Failed, None),
        "the step failed before a prompt was written"
    );
    assert_eq!(
        harness.orch.item(ids::HTUI_FEAT_3).await.status,
        Status::Blocked
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0, "no driver was built");
}

/// MOD-26 I-4 at `drive_group` (B-5): a claimed run whose fan-out phase names a persona its
/// snapshot lost fails the whole group before a token, blocks the item and settles — every
/// candidate `failed` with no prompt, `claim` answers `Ok`, and no driver is ever built.
#[tokio::test]
async fn a_claimed_fanout_group_whose_snapshot_lost_its_persona_fails_before_a_token() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.fan_out = 2;
            }
        })
        .await;
    bind_persona(
        &harness.orch,
        ids::HTUI_FEAT_3,
        "prd",
        ids::PERSONA_REVIEWER,
    )
    .await;
    let item = harness.orch.item(ids::HTUI_FEAT_3).await;
    let mut resolved = crate::graph::resolve(
        &harness.orch.store,
        &harness.orch.graphs(),
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        harness.orch.box_id(),
        None,
    )
    .await
    .expect("the bound graph resolves");
    assert_eq!(
        (
            resolved.snapshot.phases[0].fan_out,
            resolved.snapshot.phases[0].persona.as_deref()
        ),
        (2, Some("reviewer")),
        "the freeze named the persona on a fanned-out phase"
    );
    resolved.snapshot.personas.clear();
    let run = htui_core::model::RunId::new();
    harness
        .orch
        .store
        .create_run(htui_core::model::NewRun {
            workspace_id: None,
            id: run,
            project_id: item.project_id,
            item_id: item.id,
            mode: RunMode::Manual,
            target_box_id: harness.orch.box_id(),
            executing_box_id: None,
            started_by: harness.orch.user(),
            graph_snapshot: resolved.snapshot,
            repo_scope: resolved.repo_scope,
            queued_at: harness.orch.clock.now(),
            batch_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("MemStore creates the run");

    let calls = AtomicUsize::new(0);
    let graphs = harness.orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| {
        calls.fetch_add(1, Ordering::SeqCst);
        harness.orch.driver_for_key(key)
    };
    let scrubber = crate::secrets::RunSecrets::new(harness.orch.secret_source());
    let engine = crate::engine::Engine::new(
        crate::engine::fake_parts(&harness.orch, &graphs, &driver, &scrubber)
            .await
            .expect("the harness has a box"),
    );
    let outcome = Box::pin(engine.claim(run))
        .await
        .expect("an I-4 refusal settles the run; it is not an engine error");

    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("`claim` answers `Started`, not {outcome:?}");
    };
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::Failed, Some(0)),
        "the run failed at the group"
    );
    assert_eq!(
        rest.failure,
        Some(RunFailure::PromptRefused {
            phase: "prd".to_owned(),
            reason: M1_SENTENCE.to_owned(),
        })
    );
    let steps = without_capture(harness.orch.steps(run).await);
    assert_eq!(
        steps
            .iter()
            .map(|step| (
                step.fanout_index,
                step.status,
                step.prompt_digest.as_deref()
            ))
            .collect::<Vec<_>>(),
        [(0, StepStatus::Failed, None), (1, StepStatus::Failed, None),],
        "every candidate failed before a prompt was written"
    );
    assert_eq!(
        harness.orch.run(run).await.status,
        RunStatus::Failed,
        "the run settled"
    );
    assert_eq!(
        harness.orch.item(ids::HTUI_FEAT_3).await.status,
        Status::Blocked,
        "the group's refusal blocks the item"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0, "no driver was built");
}

/// MOD-26 D9, I-3: rebinding a phase's persona under a parked **v1** run moves the topology,
/// so a resume parks on it (MOD-138 D5: only a v1 run compares); editing the bound persona's
/// body under a parked v1 run does not.
#[tokio::test]
async fn rebinding_a_phase_persona_parks_a_resumed_run() {
    let harness = Harness::new().await;
    bind_persona(
        &harness.orch,
        ids::HTUI_FEAT_3,
        "plan",
        ids::PERSONA_REVIEWER,
    )
    .await;
    let (run, _) = started(&harness).await;
    crate::fake::rewrite_as_v1(&harness.orch.store, run).await;
    bind_persona(
        &harness.orch,
        ids::HTUI_FEAT_3,
        "plan",
        ids::PERSONA_ARCHITECT,
    )
    .await;
    let resumed = harness.resume(run).await.expect("the run is readable");
    assert!(
        matches!(resumed, Resume::TopologyChanged { .. }),
        "a rebound phase is a topology mismatch: {resumed:?}"
    );

    let harness = Harness::new().await;
    bind_persona(
        &harness.orch,
        ids::HTUI_FEAT_3,
        "plan",
        ids::PERSONA_REVIEWER,
    )
    .await;
    let (run, _) = started(&harness).await;
    // Only a v1 run reads the live graph (MOD-138 D5), so I-3 is checked on one.
    crate::fake::rewrite_as_v1(&harness.orch.store, run).await;
    let reviewer = harness
        .orch
        .store
        .personas()
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|row| row.id == ids::PERSONA_REVIEWER)
        .expect("the fixture seeds `reviewer`");
    let edited = harness
        .orch
        .store
        .update_persona(
            reviewer.id,
            reviewer.updated_at,
            htui_core::model::PersonaPatch {
                body: Some("A changed body.\n".to_owned()),
                ..htui_core::model::PersonaPatch::default()
            },
        )
        .await
        .expect("the edit is valid");
    assert!(matches!(edited, CasOutcome::Applied(_)), "{edited:?}");
    let resumed = harness.resume(run).await.expect("the run is readable");
    assert!(
        matches!(resumed, Resume::Walked(_)),
        "a body edit is not a topology change (I-3): {resumed:?}"
    );
}

/// MOD-12 review M3, blueprint H-3: a resume re-resolves the live graph under the run's own
/// `mode` (the one read of `run.mode` after its insert), so a parked auto run whose snapshot
/// downgraded its soft gates resumes `Walked`, not `TopologyChanged`; a parked manual run of
/// the same graph, which kept them, resumes `Walked` too. Only a **v1** run re-resolves
/// (MOD-138 D5), so the runs are rewritten as v1 before the resume.
#[tokio::test]
async fn a_parked_run_resumes_under_its_own_mode() {
    for mode in [RunMode::Auto, RunMode::Manual] {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        harness
            .repoint(ids::HTUI_FEAT_3, |phase| phase.gate = Gate::Always)
            .await;
        for attempt in [1, 2] {
            harness
                .orch
                .script("review", attempt, ScriptedStep::review("approve", "fine"));
        }
        let CommandOutcome::Started { run, rest } = harness
            .dispatch(Command::StartRun {
                item: ids::HTUI_FEAT_3,
                mode,
                repo_scope: None,
                workspace: None,
                on: None,
            })
            .await
            .expect("the walk starts")
        else {
            panic!("`StartRun` answers `Started`");
        };
        assert_eq!(rest.run, RunStatus::AwaitingApproval, "{mode:?} parks");
        let snapshot = snapshot_of(&harness, run).await;
        assert_eq!(snapshot.mode, mode);
        let downgraded = snapshot
            .phases
            .iter()
            .any(|phase| phase.gate_effective == Gate::Never);
        assert_eq!(
            downgraded,
            mode == RunMode::Auto,
            "{mode:?}: only an auto snapshot differs from the manual resolution"
        );
        if mode == RunMode::Auto {
            let parked = snapshot
                .phases
                .iter()
                .find(|phase| Some(phase.position) == rest.position)
                .expect("the run parked at a phase of its snapshot");
            assert!(parked.gate_hard, "an auto run parks at its hard gate");
        }

        crate::fake::rewrite_as_v1(&harness.orch.store, run).await;
        let resumed = Box::pin(harness.resume(run))
            .await
            .expect("the run is readable");
        assert!(
            matches!(resumed, Resume::Walked(_)),
            "{mode:?}: a resume resolves under the run's own mode: {resumed:?}"
        );
    }
}
