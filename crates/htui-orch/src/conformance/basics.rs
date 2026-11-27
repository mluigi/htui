//! What every case needs, written once, and the eleven cases of the first suite.

use super::*;

// -- what every case needs, written once ---------------------------------------------------------

/// The run's steps in `(position, attempt, fanout_index)` order.
///
/// A free function over [`Orchestrate`] rather than a method on it: `store()` is the whole seam a
/// case reads through, and a trait that also carried the three obvious projections of it would be
/// a trait milestone 3's real-isolator harness has to implement four more times for nothing.
///
/// # Panics
/// Never: `MemStore` fails no read.
pub(super) async fn steps_of<O: Orchestrate>(orch: &O, run: RunId) -> Vec<RunStep> {
    orch.store()
        .run_steps(run)
        .await
        .expect("MemStore never fails a read")
}

/// One item row.
///
/// # Panics
/// When the item is not there, which in a case means the fixture moved.
pub(super) async fn item_of<O: Orchestrate>(orch: &O, id: ItemId) -> Item {
    orch.store()
        .item(id)
        .await
        .expect("MemStore never fails a read")
        .expect("the case names an item the fixture holds")
}

/// The item's derived display state (MOD-144): its stored status over its latest graph run.
///
/// # Panics
/// When the item is not there, which in a case means the fixture moved.
pub(super) async fn state_of<O: Orchestrate>(orch: &O, id: ItemId) -> ItemState {
    crate::fake::state_in(orch.store(), id).await
}

/// One run row.
///
/// # Panics
/// When the run is not there, which in a case means the walk never created it.
pub(super) async fn run_of<O: Orchestrate>(orch: &O, id: RunId) -> Run {
    orch.store()
        .run(id)
        .await
        .expect("MemStore never fails a read")
        .expect("the case names a run the walk created")
}

/// The item's notes, which is where plan D10 puts every settle reason (`deadline elapsed`, a
/// refusing `stop_reason`, a breached cap, an unrecognised verdict) with `via_step_id` set.
///
/// **`gate_note` is not the place to look for those.** `answer_gate` is the only writer of
/// `run_step.gate_note` and it is `awaiting_approval`-only, so a step the *engine* parked or failed
/// carries no note of its own; the reason is an item note or it is nowhere — which is plan D10 as
/// T4 corrected it.
///
/// # Panics
/// Never: `MemStore` fails no read.
pub(super) async fn notes_of<O: Orchestrate>(orch: &O, item: ItemId) -> Vec<String> {
    orch.store()
        .notes(item)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .map(|note| note.body)
        .collect()
}

/// `ids::HTUI_FEAT_3` is seeded `open` with a live `queued` `RUN_2` on it, so `create_run`
/// refuses `StartRun` (MOD-144: `startable`, no live graph run) until `RUN_2` ends. Cancelling
/// it writes no item row, and is the one-line prologue every case that walks `FEAT-3` needs.
///
/// # Panics
/// When `RUN_2` is not cancellable, which means the fixture moved.
pub(super) async fn free_feat_3<O: Orchestrate>(orch: &O) {
    orch.store()
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock().now())
        .await
        .expect("the seeded run is queued and cancellable");
}

/// Repoints `item` at a clone of its graph whose phases `mutate` has edited.
///
/// **`PhasePatch` carries six fields — `name`, `position`, `template_name`, `gate_hard`,
/// `input_kinds` and `persona` (MOD-26 D5) — and `gate`, `retry_limit`, `isolation`, `fan_out`
/// and `token_budget` are none of them** (`crates/htui-core/src/model/kind.rs:230-251`), so the
/// blueprint's `update_phase(review, expected, PhasePatch { gate: Some(Gate::Never), .. })`
/// recipe does not compile. `create_phase` takes a whole `StepGraphPhase`, so a clone carrying the
/// row a case wants is the reachable edit. (`graph::override_graph` itself writes its clone
/// through one `replace_graph` since MOD-137.)
///
/// # Panics
/// When any of the three writes is refused, which means the fixture moved under the case.
pub(super) async fn repoint<O: Orchestrate>(
    orch: &O,
    item: ItemId,
    mutate: impl Fn(&mut StepGraphPhase),
) {
    let row = item_of(orch, item).await;
    let graph = orch
        .store()
        .resolve_graph(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the item resolves to a graph");
    let clone = orch
        .store()
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Project(row.project_id),
            name: format!("{}-edited", row.key),
            description: "a conformance case's edit of the live graph".to_owned(),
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
        // ck_phase_split_fan_out (MOD-137 D7): `split` follows the edited `fan_out`.
        if edited.split != htui_core::model::Split::Divide {
            edited.split = htui_core::model::Split::for_fan_out(edited.fan_out);
        }
        orch.store()
            .create_phase(&edited)
            .await
            .expect("the clone accepts its phases");
    }
    orch.store()
        .update_item(
            item,
            row.version,
            ItemPatch {
                step_graph_id: Some(Some(clone.id)),
                author_id: row.created_by,
                reason: "a conformance case's edit of the live graph".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");
}

/// Repoints `item` at a clone of its graph carrying one **extra position between `implement` and
/// `review`**, shifting every later phase up by one.
///
/// The shape is `tests/fixtures/feature-with-verify.snapshot.json`'s, which plan D5's risk row calls
/// for ("a fixture graph with an intermediate position is one of T5's recorded graphs") and which
/// nothing walked: a `verify` phase cloned off `implement`, its `template_name` left at `review`
/// because the seed ships no `verify` template, and its `output_kind` its own name so the document
/// the stand-in producer writes is distinguishable from `implement`'s.
///
/// Separate from [`repoint`] rather than a parameter of it: `repoint` edits a phase in place and
/// every one of its five callers wants exactly that, while this one changes the *shape* of the
/// graph and has to renumber around the insertion.
///
/// # Panics
/// When any of the writes is refused, which means the fixture moved under the case.
pub(super) async fn insert_verify_phase<O: Orchestrate>(orch: &O, item: ItemId) {
    let row = item_of(orch, item).await;
    let graph = orch
        .store()
        .resolve_graph(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the item resolves to a graph");
    let clone = orch
        .store()
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Project(row.project_id),
            name: format!("{}-with-verify", row.key),
            description: "an intermediate position between implement and review".to_owned(),
            is_override: false,
        })
        .await
        .expect("the name is fresh");
    let implement = graph
        .phases
        .iter()
        .find(|phase| phase.phase.name == "implement")
        .expect("the `feature` graph names an `implement` phase")
        .phase
        .position;
    for phase in &graph.phases {
        let mut edited = StepGraphPhase {
            id: PhaseId::new(),
            graph_id: clone.id,
            ..phase.phase.clone()
        };
        if edited.position > implement {
            edited.position += 1;
        }
        // ck_phase_split_fan_out (MOD-137 D7): `split` follows the edited `fan_out`.
        if edited.split != htui_core::model::Split::Divide {
            edited.split = htui_core::model::Split::for_fan_out(edited.fan_out);
        }
        orch.store()
            .create_phase(&edited)
            .await
            .expect("the clone accepts its phases");
        if edited.name == "implement" {
            orch.store()
                .create_phase(&StepGraphPhase {
                    id: PhaseId::new(),
                    position: implement + 1,
                    name: "verify".to_owned(),
                    output_kind: "verify".to_owned(),
                    template_name: "review".to_owned(),
                    input_kinds: vec!["implement".to_owned()],
                    ..edited.clone()
                })
                .await
                .expect("the inserted position is free");
        }
    }
    orch.store()
        .update_item(
            item,
            row.version,
            ItemPatch {
                step_graph_id: Some(Some(clone.id)),
                author_id: row.created_by,
                reason: "a conformance case's intermediate position".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");
}

/// Replaces one live phase's `input_kinds`, through the patch writer rather than through a clone.
///
/// The two cases that need it — a required input nothing produces, and a topology that moved under
/// a parked run — both want the edit on the graph the run already resolved, which is what
/// separates them from [`repoint`]'s clone-and-point.
///
/// # Panics
/// When the item resolves to no graph, or the phase's `updated_at` has moved.
pub(super) async fn set_input_kinds<O: Orchestrate>(
    orch: &O,
    item: ItemId,
    position: usize,
    kinds: &[&str],
) {
    let graph = orch
        .store()
        .resolve_graph(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the item resolves to a graph");
    let phase = &graph.phases[position].phase;
    orch.store()
        .update_phase(
            phase.id,
            phase.updated_at,
            PhasePatch {
                input_kinds: Some(kinds.iter().map(|kind| (*kind).to_owned()).collect()),
                ..PhasePatch::default()
            },
        )
        .await
        .expect("the phase exists and its version is current");
}

/// The project's primary repository, which the `after_hash` half of §4.4's no-progress predicate
/// needs to have anything to compare (plan D14's happy path: `repo_scope: None` resolves to it).
///
/// # Panics
/// When the project already holds a repo of this name, which the demo fixture never does
/// (`crates/htui-core/src/store/mem.rs:196`: it seeds none at all).
pub(super) async fn primary_repo<O: Orchestrate>(orch: &O) -> RepoId {
    let repo = RepoId::new();
    orch.store()
        .create_repo(NewRepo {
            id: repo,
            project_id: ids::PROJECT_HTUI,
            name: "htui".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: Vcs::Git,
        })
        .await
        .expect("the demo project has no repo yet");
    repo
}

/// `StartRun` on `item` in manual mode with no requested scope, unwrapped to its run id and rest.
///
/// # Panics
/// When the command is refused, which every caller of this helper expects not to be.
pub(super) async fn start<O: Orchestrate>(orch: &O, item: ItemId) -> (RunId, Rest) {
    start_in(orch, item, RunMode::Manual).await
}

/// `StartRun` on `item` in `mode` with no requested scope, unwrapped to its run id and rest.
///
/// # Panics
/// When the command is refused, which every caller of this helper expects not to be.
pub(super) async fn start_in<O: Orchestrate>(
    orch: &O,
    item: ItemId,
    mode: RunMode,
) -> (RunId, Rest) {
    let outcome = orch
        .dispatch(Command::StartRun {
            item,
            mode,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("the graph resolves and the box has a slot");
    let CommandOutcome::Started { run, rest } = outcome else {
        panic!("`StartRun` answers `Started`, not {outcome:?}");
    };
    (run, rest)
}

/// Answer the run's one parked step, and give back the step that was answered.
///
/// Every case that drives more than one gate goes through here rather than re-finding the parked
/// step by hand: "the step that is `awaiting_approval`" is the walk's own invariant — at most one
/// per run this milestone — and a case that looked it up by position would be asserting the
/// walk's ordering twice.
///
/// # Panics
/// When no step is parked, or when the answer is refused.
pub(super) async fn answer<O: Orchestrate>(
    orch: &O,
    run: RunId,
    answer: GateAnswer,
) -> (RunStep, Rest) {
    let steps = steps_of(orch, run).await;
    let parked = steps
        .iter()
        .find(|step| step.status == StepStatus::AwaitingApproval)
        .expect("the walk parked exactly one step")
        .clone();
    let outcome = orch
        .dispatch(Command::AnswerGate {
            run,
            step: parked.id,
            answer,
        })
        .await
        .expect("the parked gate is answerable");
    let CommandOutcome::Answered { rest } = outcome else {
        panic!("`AnswerGate` answers `Answered`, not {outcome:?}");
    };
    (parked, rest)
}

/// Answers the run's one parked step `approved` and unparks the run **without walking it**, leaving
/// the run `running` with its next position uncreated.
///
/// The two writes are `Engine::answer_gate`'s own, minus its closing `run_to_rest`
/// (`crates/htui-orch/src/engine.rs`): `answer_gate`, then the run, in that order (MOD-144: the
/// item is not written).
///
/// It exists for criterion 3. `run_to_rest` returns at its `AwaitingApproval` arm before it reads a
/// cursor, so "resume advanced nothing" asserted on a *parked* run holds however the resume behaves
/// — including with the topology guard deleted. A run that is `running` with a position to create is
/// the only state in which the assertion is about the guard.
///
/// # Panics
/// When no step is parked, or when either write is refused.
pub(super) async fn approve_without_walking<O: Orchestrate>(orch: &O, run: RunId, item: ItemId) {
    let now = orch.clock().now();
    let steps = steps_of(orch, run).await;
    let parked = steps
        .iter()
        .find(|step| step.status == StepStatus::AwaitingApproval)
        .expect("the walk parked exactly one step");
    assert!(
        orch.store()
            .answer_gate(parked.id, GateOutcome::Approved, None, now)
            .await
            .expect("the step is awaiting"),
        "the compare-and-set found the step where the walk left it"
    );
    orch.store()
        .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, now)
        .await
        .expect("the run is parked");
    assert_eq!(
        state_of(orch, item).await,
        ItemState::Running,
        "the item reads its unparked run"
    );
}

/// [`answer`] with `Approved`, `times` over, keeping the last walk's rest.
///
/// # Panics
/// As [`answer`].
pub(super) async fn approve<O: Orchestrate>(orch: &O, run: RunId, times: usize) -> Rest {
    let mut rest = None;
    for _ in 0..times {
        rest = Some(answer(orch, run, GateAnswer::Approved).await.1);
    }
    rest.expect("a case never approves zero times")
}

/// The step's `command_run` rows, in `(queued_at, id)` order (T1's `WriteStore::command_runs`).
///
/// # Panics
/// Never: `MemStore` fails no read.
pub(super) async fn command_runs_of<O: Orchestrate>(orch: &O, step: StepId) -> Vec<CommandRun> {
    orch.store()
        .command_runs(step)
        .await
        .expect("MemStore never fails a read")
}

/// The step at `(position, attempt)`, fan-out index 0.
///
/// # Panics
/// When the walk never created it, which is what the caller is asserting it did.
pub(super) fn at(steps: &[RunStep], position: i32, attempt: i32) -> &RunStep {
    steps
        .iter()
        .find(|step| step.position == position && step.attempt == attempt)
        .unwrap_or_else(|| panic!("the walk created a step at ({position},{attempt})"))
}

// -- the eleven cases ----------------------------------------------------------------------------

/// ANA-2 §12 criterion 1 (`docs/ANA-2.md:2085`): a FEAT graph walks its four phases.
///
/// The shape asserted is blueprint §7's data-flow table read from the store: one step per position
/// in `prd, plan, implement, review` order, every one `done`, one document per position carrying
/// `produced_by_step_id` of the step that earned it, and the item reading the run (MOD-144).
///
/// `prompt_digest` is asserted `Some` rather than re-hashed: stage 3's `set_step_prompt` and the
/// recorder's `record_prompt_digesting` write the same digest by construction (blueprint H-13),
/// both over the digest text ANA-5 supplies (MOD-33 D271), and a case that re-hashed a scrubbed
/// variant would be pinning the scrubber, not the walk.
pub(super) async fn feat_walks_end_to_end<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    assert_eq!(rest.position, Some(0), "every seeded phase gates `always`");
    assert_eq!(rest.failure, None);

    let steps = steps_of(&orch, run).await;
    assert_eq!(steps.len(), 1, "the walk stopped at the first gate");
    assert_eq!(
        (
            steps[0].position,
            steps[0].attempt,
            steps[0].fanout_index,
            steps[0].phase_name.as_str(),
            steps[0].status
        ),
        (0, 1, 0, "prd", StepStatus::AwaitingApproval)
    );
    assert!(
        steps[0].prompt_digest.is_some(),
        "stage 3 wrote the digest and the recorder rewrote the same one (blueprint H-13)"
    );
    assert_eq!(
        state_of(&orch, ids::HTUI_FEAT_3).await,
        ItemState::NeedsYou,
        "the park moves step and run; the parked run reads `needs you` (blueprint H-10, MOD-144)"
    );

    // Four approvals: positions 0, 1 and 2 each park the next, and the fourth finishes the run.
    for position in 0..4 {
        let (parked, _) = answer(&orch, run, GateAnswer::Approved).await;
        assert_eq!(
            parked.position, position,
            "the walk parks positions in order"
        );
    }

    let row = run_of(&orch, run).await;
    assert_eq!(row.status, RunStatus::Done);
    assert_eq!(row.finished_at, Some(orch.clock().now()));
    assert_eq!(row.failure, None);

    assert_eq!(
        state_of(&orch, ids::HTUI_FEAT_3).await,
        ItemState::Done,
        "MOD-144: the item reads its finished run"
    );
    let item = item_of(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(item.status, Status::Open, "`finish_run` writes no item");
    assert!(
        item.closed_at.is_none(),
        "only close-out stamps `closed_at` (MOD-144 Δ10)"
    );

    let steps = steps_of(&orch, run).await;
    assert_eq!(steps.len(), 4, "one step per position, no retry");
    assert_eq!(
        steps
            .iter()
            .map(|step| (
                step.position,
                step.attempt,
                step.fanout_index,
                step.phase_name.as_str(),
                step.status,
                step.gate_outcome
            ))
            .collect::<Vec<_>>(),
        [
            (
                0,
                1,
                0,
                "prd",
                StepStatus::Done,
                Some(GateOutcome::Approved)
            ),
            (
                1,
                1,
                0,
                "plan",
                StepStatus::Done,
                Some(GateOutcome::Approved)
            ),
            (
                2,
                1,
                0,
                "implement",
                StepStatus::Done,
                Some(GateOutcome::Approved)
            ),
            (
                3,
                1,
                0,
                "review",
                StepStatus::Done,
                Some(GateOutcome::Approved)
            ),
        ],
        "blueprint §7's data-flow table, read back from the store"
    );

    let documents = orch
        .store()
        .documents(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    for step in &steps {
        let head = documents
            .iter()
            .find(|head| head.kind == step.phase_name)
            .unwrap_or_else(|| {
                panic!("the sink wrote a `{}` document (plan D13)", step.phase_name)
            });
        assert_eq!(
            head.produced_by_step_id,
            Some(step.id),
            "the `{}` document names the step that produced it",
            step.phase_name
        );
    }
}

/// ANA-2 §12 criterion 2 (`docs/ANA-2.md:2088`): a live run reads its snapshot, never the graph.
///
/// Two halves, and the second is the one that makes the first mean anything. A run started *before*
/// the edit keeps parking at every remaining position because its `graph_snapshot` says `always`;
/// a run started *after* it reads `never` and walks to `done` without parking once. Without the
/// second half a walk that had simply stopped reading gates at all would pass.
///
/// The second run is on a **different item** because the first item's run is still the one under
/// test: `create_run` moves an item `open | failed -> queued`, so the same item cannot start a
/// second run until the first is finished, and finishing it first would lose the live-run half.
pub(super) async fn live_run_ignores_a_gate_edit<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        rest.position,
        Some(0),
        "the snapshot's `prd` gates `always`"
    );

    // The live graph now says `never` at every phase. The run does not read it.
    repoint(&orch, ids::HTUI_FEAT_3, |phase| phase.gate = Gate::Never).await;

    for position in 1..4 {
        approve(&orch, run, 1).await;
        let steps = steps_of(&orch, run).await;
        assert_eq!(
            at(&steps, position, 1).status,
            StepStatus::AwaitingApproval,
            "position {position} parked on the snapshot's `always`, not the live graph's `never`"
        );
    }
    let rest = approve(&orch, run, 1).await;
    assert_eq!(rest.run, RunStatus::Done);

    // A second item, repointed the same way, started *after* the edit: `never` all the way down.
    repoint(&orch, ids::HTUI_ANA_2, |phase| phase.gate = Gate::Never).await;
    let (second, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::Done, None, None),
        "a run created after the edit walks its own snapshot, and that one says `never`"
    );

    let steps = steps_of(&orch, second).await;
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.phase_name.as_str(), step.status, step.gate_outcome))
            .collect::<Vec<_>>(),
        [
            ("research", StepStatus::Done, Some(GateOutcome::Skipped)),
            ("verdict", StepStatus::Done, Some(GateOutcome::Skipped)),
        ],
        "`never` passes a step `running -> done` with `gate_outcome = 'skipped'` (MOD-37 R-5, \
         ANA-2 §4.2)"
    );
    assert_eq!(state_of(&orch, ids::HTUI_ANA_2).await, ItemState::Done);
}

/// ANA-2 §12 criterion 3 (`docs/ANA-2.md:2090`): the graph moved under a parked **v1** run.
///
/// MOD-138 D5: only a v1 run (a snapshot written before MOD-138, here a [`rewrite_as_v1`]
/// fixture) still compares against the live graph; `a_v2_run_walks_on_after_a_live_edit` is the
/// v2 twin, which walks on.
///
/// `input_kinds` is the edit because it is both one of `PhasePatch`'s six fields and a
/// `SnapshotPhase` field, so patching it moves the `topology` digest — which is the whole content of
/// the criterion. The assertion is that **nothing advanced**: the same step rows, plus a note an
/// operator can read. The second half proves the comparison is a comparison and not a constant: an
/// unedited run resumes into the walk and creates the next position's step.
///
/// **The run is left `running` with a position to create, and that is the load-bearing part.** A
/// walk on a parked run returns at `run_to_rest`'s `AwaitingApproval` arm before it ever reads a
/// cursor, so with the run parked the step rows are equal before and after however `resume` behaves
/// — with the topology guard and without it. Approving the first gate through
/// [`approve_without_walking`] puts the run in the one state where "nothing advanced" is a claim
/// about the guard: position 0 is `done`, position 1 has no row, and a walk would create one.
pub(super) async fn topology_mismatch_parks_on_resume<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    rewrite_as_v1(orch.store(), run).await;
    approve_without_walking(&orch, run, ids::HTUI_FEAT_3).await;
    assert_eq!(
        run_of(&orch, run).await.status,
        RunStatus::Running,
        "the run is mid-walk: `resume` is the next thing that would advance it"
    );

    set_input_kinds(&orch, ids::HTUI_FEAT_3, 0, &["spec"]).await;

    let before = steps_of(&orch, run).await;
    assert_eq!(
        before
            .iter()
            .map(|step| (step.position, step.attempt, step.status))
            .collect::<Vec<_>>(),
        [(0, 1, StepStatus::Done)],
        "one answered step, and position 1 owed"
    );
    let resumed = orch.resume(run).await.expect("the run is readable");
    let Resume::TopologyChanged {
        snapshot,
        live,
        rest,
    } = resumed
    else {
        panic!("the live graph moved, so the digests differ: {resumed:?}");
    };
    assert_ne!(snapshot, live, "two digests, and they are not the same one");
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "the run is parked where it was, owing the position it owed: a mismatch is a human's \
         decision, not the engine's (MOD-4 plan D159)"
    );
    assert_eq!(
        state_of(&orch, ids::HTUI_FEAT_3).await,
        ItemState::NeedsYou,
        "the item follows its run to the gate"
    );

    let after = steps_of(&orch, run).await;
    assert_eq!(after.len(), before.len(), "the walk is not advanced");
    assert_eq!(
        after
            .iter()
            .map(|step| (step.position, step.attempt, step.status))
            .collect::<Vec<_>>(),
        before
            .iter()
            .map(|step| (step.position, step.attempt, step.status))
            .collect::<Vec<_>>()
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.iter().any(|body| body.contains("topology mismatch")),
        "ANA-2 invariant 7: a refusal a human can read: {notes:?}"
    );

    // An unedited run resumes into the walk instead — and the walk does something. A v1 one too:
    // the lifted snapshot's edges are the live graph's default edges (MOD-138 D4, D5).
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    rewrite_as_v1(orch.store(), run).await;
    approve_without_walking(&orch, run, ids::HTUI_FEAT_3).await;
    let resumed = orch.resume(run).await.expect("the run is readable");
    let Resume::Walked(rest) = resumed else {
        panic!("an untouched graph still hashes to the run's own topology: {resumed:?}");
    };
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "the walk ran position 1 and parked at its gate"
    );
    assert_eq!(
        steps_of(&orch, run)
            .await
            .iter()
            .map(|step| (step.position, step.attempt, step.status))
            .collect::<Vec<_>>(),
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::AwaitingApproval),
        ],
        "which is the row the edited half proves the guard withheld"
    );
}

/// ANA-2 §12 criterion 5 (`docs/ANA-2.md:2096`): approve is refused without the artefact, and the
/// refusal writes nothing.
///
/// The step still settled `Failed(MissingOutput)` and `always` still parked it — that is stage 6's
/// job and it is not what the criterion is about. What the criterion is about is the *next* command:
/// `AnswerGate { Approved }` names the missing kind and leaves every row exactly where it was.
pub(super) async fn approve_needs_the_output_document<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    orch.script("prd", 1, ScriptedStep::done_without_output());

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "`always` parks it");

    let before = steps_of(&orch, run).await;
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].status, StepStatus::AwaitingApproval);
    let documents_before = orch
        .store()
        .documents(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .len();

    let refused = orch
        .dispatch(Command::AnswerGate {
            run,
            step: before[0].id,
            answer: GateAnswer::Approved,
        })
        .await
        .expect_err("there is no `prd` document to approve");
    assert!(
        matches!(&refused, EngineError::MissingOutputForApproval { kind, step }
            if kind == "prd" && *step == before[0].id),
        "the refusal names the kind the human has to supply: {refused}"
    );

    let after = steps_of(&orch, run).await;
    assert_eq!(after.len(), 1, "a refused approve creates no row");
    assert_eq!(after[0].status, StepStatus::AwaitingApproval);
    assert_eq!(after[0].gate_outcome, None, "and answers no gate");
    assert_eq!(
        run_of(&orch, run).await.status,
        RunStatus::AwaitingApproval,
        "nor does it move the run"
    );
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::NeedsYou);
    assert_eq!(
        orch.store()
            .documents(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .len(),
        documents_before,
        "and writes no document of its own"
    );
}

/// MOD-73 (ANA-2 §4.2 as amended; §4.2's gate-answer row "edits the artifact"): a version of the
/// parked step's `output_kind` written by hand at the gate (`produced_by_step_id` `NULL`, as the
/// Backlog's Docs `v` writes it since MOD-13) and then `approved` is what the next phase's stage 3
/// reads, because it is newer than the step's own output.
///
/// The observable is the next step's recorded prompt, the bytes its agent was sent: the
/// `documents:prd` section carries the edit's version and body, and the step's own body appears
/// nowhere in it. The resolver is asserted at the run's seat too, so the prompt and §4.2 cannot
/// disagree unnoticed.
pub(super) async fn a_gate_edit_is_what_the_next_phase_reads<H: CaseHarness>(harness: &H) {
    const WRITTEN: &str = "PRD as the prd step wrote it.";
    const EDITED: &str = "PRD as the human edited it at the gate.";
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    orch.script("prd", 1, ScriptedStep::done_with_output(WRITTEN));

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0)),
        "`prd` parks at its `always` gate with its output written"
    );
    let steps = steps_of(&orch, run).await;
    let parked = at(&steps, 0, 1).clone();
    let written = orch
        .store()
        .documents(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|head| head.kind == "prd" && head.produced_by_step_id == Some(parked.id))
        .expect("the parked step wrote its `prd`");

    // The edit: a new version, by hand, while the run is parked (R-ENT-12: append-only).
    let edited = orch
        .store()
        .write_document(NewDocument {
            id: DocumentId::new(),
            item_id: ids::HTUI_FEAT_3,
            kind: "prd".to_owned(),
            title: "prd (edited at the gate)".to_owned(),
            body: EDITED.to_owned(),
            produced_by_step_id: None,
            created_by: ids::USER,
            created_at: orch.clock().now(),
        })
        .await
        .expect("the item and the user exist");
    assert!(
        edited.version > written.version,
        "the edit is the newer version: v{} after the step's v{}",
        edited.version,
        written.version
    );

    let (answered, rest) = answer(&orch, run, GateAnswer::Approved).await;
    assert_eq!(
        answered.id, parked.id,
        "the approve answered the edited step"
    );
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "approve walked on: `plan` ran and parked"
    );

    let steps = steps_of(&orch, run).await;
    let prompt = prompt_text(&orch, at(&steps, 1, 1).id).await;
    let section = format!(
        "<section name=\"documents:prd\" kind=\"prd\" version=\"{}\">\n{EDITED}\n</section>",
        edited.version
    );
    assert!(
        prompt.contains(&section),
        "`plan`'s stage 3 read the edit, v{}:\n{prompt}",
        edited.version
    );
    assert!(
        !prompt.contains(WRITTEN),
        "and not the step's own output, which the edit superseded:\n{prompt}"
    );

    let inputs = orch
        .store()
        .resolve_inputs(ids::HTUI_FEAT_3, run, &["prd".to_owned()])
        .await
        .expect("MemStore never fails a read");
    assert_eq!(
        inputs
            .first()
            .and_then(|input| input.document.as_ref())
            .map(|document| document.id),
        Some(edited.id),
        "§4.2's resolver at the run's seat answers the edit"
    );
}

/// ANA-2 §12 criterion 6 (`docs/ANA-2.md:2098`): a human's rejection loops once, then escalates.
///
/// The case runs with a **primary repo in scope** and two *different* `after_hash` values on the two
/// implement attempts, so §4.4's no-progress predicate answers false both times and the only thing
/// left that can stop the loop is the retry budget — `Exhausted` at `retry_limit = 1`, which is what
/// the criterion names. `identical_after_hash_stops_the_loop` is the same walk with the predicate
/// allowed to fire, and the pair is only a pair because this one pins the other reason.
///
/// One scripted hash is queued per step the walk takes, in walk order: the isolator's queue is a
/// FIFO consumed once per `capture`, and `capture` is called once per step.
pub(super) async fn review_rejection_loops_then_escalates<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let repo = primary_repo(&orch).await;

    orch.script("review", 1, ScriptedStep::review("approve", "first"));
    orch.script("review", 2, ScriptedStep::review("approve", "second"));
    for hash in ["prd", "plan", "h1", "review-1", "h2", "review-2"] {
        orch.isolator().script_after(Some(hash));
    }

    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        run_of(&orch, run).await.repo_scope,
        vec![repo],
        "plan D14: `repo_scope: None` resolves to the primary repo"
    );

    // prd, plan, implement 1; the walk then parks at `review`.
    approve(&orch, run, 3).await;
    let steps = steps_of(&orch, run).await;
    assert_eq!(at(&steps, 3, 1).status, StepStatus::AwaitingApproval);

    let (_, rest) = answer(
        &orch,
        run,
        GateAnswer::Rejected {
            note: "no tests".to_owned(),
        },
    )
    .await;
    assert_eq!(
        rest.run,
        RunStatus::AwaitingApproval,
        "the loop resumed and parked the new implement"
    );

    let steps = steps_of(&orch, run).await;
    assert_eq!(
        at(&steps, 2, 1).status,
        StepStatus::Superseded,
        "plan D5: the implement being redone is retired"
    );
    assert_eq!(
        at(&steps, 3, 1).status,
        StepStatus::Cancelled,
        "plan D5 as T4 corrected it: `failed -> superseded` is illegal, so the rejecting review is \
         retired by the one legal move it has; left `failed` it would rest the walk on it forever"
    );
    assert_eq!(
        at(&steps, 3, 1).gate_outcome,
        Some(GateOutcome::Rejected),
        "`transition_step` moves `status` and nothing else, so the verdict survives the retire"
    );
    assert_eq!(at(&steps, 3, 1).gate_note.as_deref(), Some("no tests"));
    assert_eq!(at(&steps, 2, 2).status, StepStatus::AwaitingApproval);

    // The re-run implement reads the rejecting review through the ordinary `input_kinds`.
    let inputs = orch
        .store()
        .resolve_inputs(
            ids::HTUI_FEAT_3,
            run,
            &["plan".to_owned(), "review".to_owned()],
        )
        .await
        .expect("MemStore never fails a read");
    assert!(
        inputs
            .iter()
            .any(|input| input.kind == "review" && input.document.is_some()),
        "§4.4's carried review arrives through §4.2's resolver, not through a side channel"
    );

    // Approve the second implement; the second review parks; reject it and the budget is out.
    approve(&orch, run, 1).await;
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        at(&steps, 3, 2).status,
        StepStatus::AwaitingApproval,
        "the review re-ran at its own attempt"
    );

    let (_, rest) = answer(
        &orch,
        run,
        GateAnswer::Rejected {
            note: "still no tests".to_owned(),
        },
    )
    .await;
    assert_eq!(
        rest.failure,
        Some(RunFailure::ReviewLoopExhausted(2)),
        "`retry_limit = 1` on `implement` permits two attempts and no more"
    );

    let row = run_of(&orch, run).await;
    assert_eq!(
        row.status,
        RunStatus::AwaitingApproval,
        "escalate is not terminate"
    );
    assert!(
        row.failure.is_none(),
        "blueprint A-4: `run.failure` stays NULL on a parked run, and `Rest.failure` is the only \
         place the reason is readable"
    );
    assert_eq!(
        item_of(&orch, ids::HTUI_FEAT_3).await.status,
        Status::Blocked
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.iter().any(|body| {
            body.contains("review loop exhausted after 2 attempts")
                && body.contains("phase `implement`")
                && body.contains("attempt 2")
                && body.contains("stop reason `exhausted`")
        }),
        "criterion 6's escalation note, verbatim: {notes:?}"
    );
    assert!(
        !steps_of(&orch, run)
            .await
            .iter()
            .any(|step| step.attempt > 2),
        "the loop stopped rather than creating a third attempt"
    );
}

/// ANA-2 §12 criterion 7 (`docs/ANA-2.md:2103`): two identical `after_hash` values stop the loop
/// *before* its retry budget says so.
///
/// `retry_limit` is raised to 3 on `implement`, so `may_attempt(3, 3)` would have permitted a third
/// attempt: if the loop stops after two, the predicate is what stopped it and not the budget. The
/// hash half of the predicate answers false on an empty scope, so the case needs a primary repo —
/// which is also plan D14's happy path.
pub(super) async fn identical_after_hash_stops_the_loop<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let repo = primary_repo(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "implement" {
            phase.retry_limit = 3;
        }
    })
    .await;
    // Every capture reports the same hash; the two the predicate reads are the two implements'.
    for _ in 0..16 {
        orch.isolator().script_after(Some("same"));
    }

    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(run_of(&orch, run).await.repo_scope, vec![repo]);

    approve(&orch, run, 3).await; // prd, plan, implement 1
    answer(
        &orch,
        run,
        GateAnswer::Rejected {
            note: "attempt 1 is no better".to_owned(),
        },
    )
    .await; // review 1 -> the loop resumes at implement 2
    approve(&orch, run, 1).await; // implement 2
    let (_, rest) = answer(
        &orch,
        run,
        GateAnswer::Rejected {
            note: "attempt 2 is no better".to_owned(),
        },
    )
    .await; // review 2 -> identical `after_hash`, so the loop stops

    assert_eq!(rest.failure, Some(RunFailure::ReviewLoopExhausted(2)));
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);
    assert_eq!(
        item_of(&orch, ids::HTUI_FEAT_3).await.status,
        Status::Blocked
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.iter().any(|body| {
            body.contains("review loop exhausted after 2 attempts")
                && body.contains("stop reason `no_progress_hash`")
        }),
        "the budget permitted a third attempt; the predicate is what stopped it: {notes:?}"
    );
    assert!(
        !steps_of(&orch, run)
            .await
            .iter()
            .any(|step| step.attempt == 3),
        "no third implement attempt was created, though `retry_limit = 3` would have allowed one"
    );
}

/// CLEAN-4 (plan D4): two identical review documents stop the loop *before* its retry budget says
/// so, on `no_progress_review`, criterion 7's other half.
///
/// The twin of `identical_after_hash_stops_the_loop` with the halves swapped. **No repo is in
/// scope**, so the hash half answers false on the empty `repo_scope` and cannot be what stops
/// the loop. Both review attempts are scripted with one body, so the review half does.
/// `retry_limit = 3` on `implement` again means the budget would have permitted a third attempt.
pub(super) async fn identical_reviews_stop_the_loop<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "implement" {
            phase.retry_limit = 3;
        }
    })
    .await;
    orch.script(
        "review",
        1,
        ScriptedStep::review("request-changes", "no tests"),
    );
    orch.script(
        "review",
        2,
        ScriptedStep::review("request-changes", "no tests"),
    );

    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        run_of(&orch, run).await.repo_scope.is_empty(),
        "plan D14: no primary repo, so `repo_scope: None` resolves to nothing and the hash half \
         cannot decide"
    );

    approve(&orch, run, 3).await; // prd, plan, implement 1
    answer(
        &orch,
        run,
        GateAnswer::Rejected {
            note: "attempt 1 is no better".to_owned(),
        },
    )
    .await; // review 1 -> the loop resumes at implement 2
    approve(&orch, run, 1).await; // implement 2
    let (_, rest) = answer(
        &orch,
        run,
        GateAnswer::Rejected {
            note: "attempt 2 is no better".to_owned(),
        },
    )
    .await; // review 2 -> the same review, so the loop stops

    assert_eq!(rest.failure, Some(RunFailure::ReviewLoopExhausted(2)));
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);
    assert_eq!(
        item_of(&orch, ids::HTUI_FEAT_3).await.status,
        Status::Blocked
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.iter().any(|body| {
            body.contains("review loop exhausted after 2 attempts")
                && body.contains("stop reason `no_progress_review`")
        }),
        "the budget permitted a third attempt and no repo was in scope; the review half is what \
         stopped it: {notes:?}"
    );
    assert!(
        !steps_of(&orch, run)
            .await
            .iter()
            .any(|step| step.attempt == 3),
        "no third implement attempt was created, though `retry_limit = 3` would have allowed one"
    );
}

/// `docs/ANA-2.md:412-415`: a required input that resolves to nothing fails the run before a token
/// is spent, and the step's empty `prompt_digest` is what proves no prompt was ever assembled.
///
/// The kind is `spec` because nothing in the `feature` graph produces one: §5.3's back-edge rule
/// excuses an input a *later* position outputs (that is how the seeded `implement`'s `review` input
/// is legal on attempt 1, blueprint H-8), and a kind no position outputs cannot be excused by it.
pub(super) async fn missing_input_fails_before_a_token<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    set_input_kinds(&orch, ids::HTUI_FEAT_3, 0, &["spec"]).await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Failed);
    assert_eq!(rest.position, Some(0));
    assert_eq!(
        rest.failure,
        Some(RunFailure::MissingInput("spec".to_owned()))
    );

    let row = run_of(&orch, run).await;
    assert_eq!(row.failure.as_deref(), Some("missing input document: spec"));
    assert!(row.finished_at.is_some(), "a failed run is a finished run");
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::Failed);

    // MOD-164 D11: the failed run also ends with its capture row, skipped (no light model).
    let steps = without_capture(steps_of(&orch, run).await);
    assert_eq!(steps.len(), 1, "stage 3 fails the one step it reached");
    assert_eq!(steps[0].status, StepStatus::Failed);
    assert!(
        steps[0].prompt_digest.is_none(),
        "no prompt was assembled, so no token was spent"
    );
    assert!(steps[0].usage.is_none(), "and no session was opened");
}

/// `docs/ANA-2.md:429-430`: a step that produced no document of its `output_kind` settles `failed`,
/// and with the gate out of the way the walk spends the retry budget and then fails the run.
///
/// The gate has to be `never` for the retry cell to be reachable at all: under `always` the failed
/// step parks and waits for a human, which is `approve_needs_the_output_document`'s case. Two
/// attempts against `retry_limit = 1` is plan D3's count — the limit is the number of *additional*
/// attempts.
pub(super) async fn missing_output_settles_failed<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "prd" {
            phase.gate = Gate::Never;
        }
    })
    .await;
    orch.script("prd", 1, ScriptedStep::done_without_output());
    orch.script("prd", 2, ScriptedStep::done_without_output());

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Failed);
    assert_eq!(rest.failure, Some(RunFailure::MissingOutput));
    assert_eq!(
        run_of(&orch, run).await.failure.as_deref(),
        Some("missing_output")
    );
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::Failed);

    let steps = steps_of(&orch, run).await;
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.position, step.attempt, step.status))
            .collect::<Vec<_>>(),
        // MOD-164 D11: the failed run ends with its capture row, skipped (no light model).
        [
            (-4, 1, StepStatus::Done),
            (0, 1, StepStatus::Failed),
            (0, 2, StepStatus::Failed)
        ],
        "plan D3: `retry_limit = 1` permits two attempts and no more"
    );
    assert!(
        orch.store()
            .documents(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .iter()
            .all(|head| head.kind != "prd"),
        "neither attempt produced the `prd` the phase names"
    );
}

/// `docs/ANA-2.md:476-482`: a gated phase whose only candidate cannot answer a permission request
/// is refused, the item is `blocked` **and not** `failed`, and the reason is a note a human reads.
///
/// The interlock reads `registry::caps_for` from the *agent row* and not from the driver (plan D6),
/// so the candidates map is the knob: `AGENT_CLAUDE_CLI` has `permission_requests: false` and
/// `edit_proposals: false` (`crates/htui-agent/src/registry.rs:178-181`). The refusal lands at
/// stage 1, **before any step row exists** — which is the assertion that separates it from a step
/// that ran and then failed.
pub(super) async fn cli_agent_is_refused_at_a_gated_phase<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    orch.with_candidates("prd", vec![(ids::AGENT_CLAUDE_CLI, "default")]);

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Failed);
    assert_eq!(rest.failure, Some(RunFailure::MissingCapability));
    assert_eq!(
        run_of(&orch, run).await.failure.as_deref(),
        Some("missing_capability: inline_approval")
    );
    assert_eq!(
        item_of(&orch, ids::HTUI_FEAT_3).await.status,
        Status::Blocked,
        "the item is blocked before the run is failed (blueprint H-16): the reverse order would \
         leave it `failed`, and `blocked` is what a human can act on"
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes
            .iter()
            .any(|body| body.contains("missing_capability: inline_approval")),
        "ANA-2 invariant 7: a refusal a human can read: {notes:?}"
    );
    assert!(
        steps_of(&orch, run).await.is_empty(),
        "stage 1 refuses before a step row exists, so no token was spent and none can be"
    );
}

/// `docs/ANA-2.md:439` and plan D8: a step that outlives its deadline settles `failed`, with no
/// sleep anywhere, and the reason is readable on the item.
///
/// `set_app_setting("step_deadline_seconds", 1)` is the only rung a case can reach: `SettingKey` is
/// a closed enum of eleven that does not carry the key and `ProjectPatch` has no `settings` field, so
/// the app rung is the one that can be planted. The elapse happens between the driver's `done` and
/// the settle, which is exactly where a real overrun would be noticed.
///
/// The reason is asserted on the **item's notes** and not on `gate_note`: plan D10 as T4 corrected
/// it writes every settle reason as an item note with `via_step_id`, because `answer_gate` is the
/// only writer of `gate_note` and it never runs on a step the engine itself failed.
pub(super) async fn step_deadline_settles_failed<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    orch.store()
        .set_app_setting("step_deadline_seconds", serde_json::json!(1));
    orch.advance_after_done(TimeDelta::seconds(5));

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        rest.run,
        RunStatus::AwaitingApproval,
        "`always` parks the failed step rather than failing the run"
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].status, StepStatus::AwaitingApproval);
    assert_eq!(
        steps[0].gate_note, None,
        "plan D10 as T4 corrected it: a parked step carries no note of its own"
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.iter().any(|body| body.contains("deadline elapsed")),
        "the settle's reason is readable on the item: {notes:?}"
    );
}

/// Plan D7's terminal writer, read from both ends of the walk (MOD-144: it writes no item).
///
/// The prologue is the first end: `finish_run(RUN_2, Cancelled)` is what frees `FEAT-3`, and it
/// frees it without touching the item row — the cancelled run is skipped by the latest-run rule,
/// so the item reads `open` again. Criterion 1's tail is the second: one `finish_run` at the last
/// approve stamps `run.finished_at`, the item reads `done`, and no separate `transition_run` is
/// needed to get there.
pub(super) async fn finish_run_is_the_last_write<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let seeded = item_of(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(seeded.status, Status::Open);
    assert_eq!(
        state_of(&orch, ids::HTUI_FEAT_3).await,
        ItemState::Queued,
        "the fixture seeds `FEAT-3` open behind the live `RUN_2`"
    );
    free_feat_3(&orch).await;
    assert_eq!(
        state_of(&orch, ids::HTUI_FEAT_3).await,
        ItemState::Open,
        "the cancelled run is skipped: the item reads `open`"
    );
    let freed = item_of(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (freed.version, freed.updated_at),
        (seeded.version, seeded.updated_at),
        "MOD-144: cancelling the run wrote no item row"
    );
    assert_eq!(run_of(&orch, ids::RUN_2).await.status, RunStatus::Cancelled);

    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    approve(&orch, run, 4).await;

    let finished = orch.clock().now();
    let row = run_of(&orch, run).await;
    assert_eq!(row.status, RunStatus::Done);
    assert_eq!(
        row.finished_at,
        Some(finished),
        "the last write of the walk is `finish_run`, at the last approve's instant"
    );
    assert_eq!(row.failure, None, "a `done` run names no failure");

    assert_eq!(
        state_of(&orch, ids::HTUI_FEAT_3).await,
        ItemState::Done,
        "the item reads its finished run"
    );
    let item = item_of(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(item.status, Status::Open, "`finish_run` writes no item");
    assert!(
        item.closed_at.is_none(),
        "only close-out stamps `closed_at` (MOD-144 Δ10)"
    );
}

/// Plan D4's **automatic** entry point (`docs/ANA-2.md:450`, the `never` × `rejected` cell): the
/// walk reads `verdict: request-changes` off the review it just ran and loops with no human in it.
///
/// D4 predicted this path would be the unreached one — "the seeded `review` phase's gate is
/// `always`, so in manual mode the automatic path is the unreached one" — and every other case that
/// loops goes through `AnswerGate { Rejected }` instead. Repointing `review` to `never` is what
/// makes the cell reachable, and the shape asserted is the same retirement criterion 6 asserts for
/// the human path: identical rows, which is D4's "one routine, two callers" read back from the
/// store.
///
/// The two review attempts are scripted apart — `request-changes` then `approve` — so the loop is
/// entered once and then left by the review passing, which is the branch that ends in a `done` run.
pub(super) async fn a_never_gate_rejection_loops_the_review<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "review" {
            phase.gate = Gate::Never;
        }
    })
    .await;
    orch.script(
        "review",
        1,
        ScriptedStep::review("request-changes", "first"),
    );
    orch.script("review", 2, ScriptedStep::review("approve", "second"));

    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;

    // prd, plan, implement 1. The walk then runs `review` itself, settles it `rejected`, and comes
    // back round to park the implement the loop re-created — no human answered the review.
    let rest = approve(&orch, run, 3).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::AwaitingApproval, Some(2), None),
        "the loop resumed at `implement` and the `always` gate there parked it"
    );

    let steps = steps_of(&orch, run).await;
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.position, step.attempt, step.status))
            .collect::<Vec<_>>(),
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Done),
            (2, 1, StepStatus::Superseded),
            (2, 2, StepStatus::AwaitingApproval),
            (3, 1, StepStatus::Cancelled),
        ],
        "plan D5's retirement, reached without a human: the implement is superseded and the \
         rejecting review is cancelled, because `failed -> superseded` is illegal"
    );
    assert_eq!(
        at(&steps, 3, 1).gate_outcome,
        Some(GateOutcome::Rejected),
        "the automatic path parks the review first precisely so `answer_gate` can record this: \
         nothing else writes `gate_outcome = 'rejected'` with its note"
    );
    assert_eq!(
        at(&steps, 3, 1).gate_note.as_deref(),
        Some("verdict: request-changes"),
        "the note is the review's own verdict line (`docs/ANA-2.md:748`), not a human's sentence"
    );

    // Approve the re-run implement; the second review approves itself and the run finishes.
    let rest = approve(&orch, run, 1).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::Done, None, None),
        "the loop terminates: a `never` review that approves walks the run straight to `done`"
    );

    let steps = steps_of(&orch, run).await;
    assert_eq!(
        at(&steps, 3, 2).status,
        StepStatus::Done,
        "the second review ran at its own attempt and passed"
    );
    assert_eq!(
        at(&steps, 3, 2).gate_outcome,
        Some(GateOutcome::Skipped),
        "`never` passes a step `running -> done` with `gate_outcome = 'skipped'` (MOD-37 R-5)"
    );
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::Done);
}

/// The automatic entry point out of budget: `docs/ANA-2.md:746`'s escalation, reached with no human
/// in the loop.
///
/// The twin of `review_rejection_loops_then_escalates`, which drives the same escalation through
/// `AnswerGate { Rejected }`. Both review attempts reject and their bodies differ, so §4.4's
/// no-progress predicate answers false on both halves and `Exhausted` — `retry_limit = 1` on
/// `implement`, which permits two attempts — is the only thing left that can stop the loop. That is
/// what makes the `after N attempts` count in the note mean the budget and not the predicate.
pub(super) async fn a_never_gate_rejection_escalates_when_the_budget_is_out<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "review" {
            phase.gate = Gate::Never;
        }
    })
    .await;
    orch.script(
        "review",
        1,
        ScriptedStep::review("request-changes", "first"),
    );
    orch.script(
        "review",
        2,
        ScriptedStep::review("request-changes", "second"),
    );

    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    approve(&orch, run, 3).await; // prd, plan, implement 1 -> review 1 rejects -> implement 2 parks
    let rest = approve(&orch, run, 1).await; // implement 2 -> review 2 rejects, and the budget is out

    assert_eq!(
        rest.failure,
        Some(RunFailure::ReviewLoopExhausted(2)),
        "`retry_limit = 1` on `implement` permits two attempts and no more"
    );
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(3)),
        "escalate is not terminate: the run parks at the review that rejected"
    );

    let row = run_of(&orch, run).await;
    assert_eq!(row.status, RunStatus::AwaitingApproval);
    assert!(
        row.failure.is_none(),
        "blueprint A-4: `run.failure` stays NULL on a parked run"
    );
    assert_eq!(
        item_of(&orch, ids::HTUI_FEAT_3).await.status,
        Status::Blocked
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.iter().any(|body| {
            body.contains("review loop exhausted after 2 attempts")
                && body.contains("phase `implement`")
                && body.contains("stop reason `exhausted`")
        }),
        "`docs/ANA-2.md:746`'s wording, verbatim, on the automatic path too: {notes:?}"
    );

    let steps = steps_of(&orch, run).await;
    assert_eq!(
        at(&steps, 3, 2).status,
        StepStatus::Failed,
        "`answer_gate(Rejected)` lands the review `failed`, and the loop stopped before retiring it"
    );
    assert_eq!(
        at(&steps, 3, 2).gate_outcome,
        Some(GateOutcome::Rejected),
        "the verdict is on the row a human is about to read"
    );
    assert!(
        !steps.iter().any(|step| step.attempt > 2),
        "the loop stopped rather than creating a third attempt"
    );
}

/// `docs/ANA-2.md:449`, both halves: `on_failure` passes a settle `ok` through and parks a settle
/// `failed`.
///
/// The only gate value no case reached. It is the one row of §4.2's table that *depends* on the
/// settle outcome without looping — `always` parks on all three and `never` parks on none — so a
/// single half would not pin it: a gate that always passed and a gate that always parked would each
/// satisfy one of the two assertions below.
///
/// Both halves use `prd`, which is position 0, so the failing half's park is the run's first stop
/// and nothing earlier can be mistaken for it.
pub(super) async fn on_failure_passes_ok_and_parks_failed<H: CaseHarness>(harness: &H) {
    // Half 1: the settle is `ok`, so the gate does not stop and the walk moves on.
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "prd" {
            phase.gate = Gate::OnFailure;
        }
    })
    .await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "`prd` did not stop, so the first gate the walk met is `plan`'s `always`"
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.position, step.phase_name.as_str(), step.status))
            .collect::<Vec<_>>(),
        [
            (0, "prd", StepStatus::Done),
            (1, "plan", StepStatus::AwaitingApproval),
        ]
    );
    assert_eq!(
        at(&steps, 0, 1).gate_outcome,
        Some(GateOutcome::Skipped),
        "`on_failure` passes an ok settle with `gate_outcome = 'skipped'` (MOD-37 R-5)"
    );

    // Half 2: the same gate, the same phase, a settle that failed — and now it stops.
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "prd" {
            phase.gate = Gate::OnFailure;
        }
    })
    .await;
    orch.script("prd", 1, ScriptedStep::done_without_output());

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::AwaitingApproval, Some(0), None),
        "a failed settle under `on_failure` parks for a human rather than failing the run"
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.position, step.attempt, step.status))
            .collect::<Vec<_>>(),
        [(0, 1, StepStatus::AwaitingApproval)],
        "the gate stopped the walk, so no retry was admitted — which is what separates this row \
         from `never`'s, where the same settle spends the budget and then fails the run"
    );
    assert_eq!(
        run_of(&orch, run).await.status,
        RunStatus::AwaitingApproval,
        "the park moves step, run and item (blueprint H-10)"
    );
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::NeedsYou);
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.iter().any(|body| body.contains("missing_output")),
        "ANA-2 invariant 7: the parked step's reason is readable on the item: {notes:?}"
    );
}

/// Plan D5's intermediate position (`docs/ANA-2.md:721-722`), walked rather than described.
///
/// ANA-2 §4.4 step 3 retires the reviewed implement and the rejecting review and says nothing about
/// what sits between them, while step 5 has every position in between "re-run, at the same `attempt`
/// value" — which, taken literally, leaves a `done` step at the attempt the walk is about to
/// re-insert and trips `UNIQUE (run_id, position, attempt, fanout_index)`. D5 answers it with
/// per-position attempts and the whole chain retired; the answer had a topology digest pinning it
/// (`tests/fixtures.rs`) and no walk executing it, so neither the `done -> superseded` of an
/// intermediate position nor the collision it avoids was ever run.
///
/// The graph is `feature` with a `verify` phase at position 3, so `review` is at 4 and the chain
/// `retire` covers is three positions rather than two. The shape asserted is the one D5 prescribes:
/// `(2,1)` and `(3,1)` superseded, `(4,1)` cancelled, then `(2,2)`, `(3,2)` and `(4,2)` — every
/// position at *its own* next attempt.
pub(super) async fn an_intermediate_position_is_retired_by_the_loop<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    insert_verify_phase(&orch, ids::HTUI_FEAT_3).await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.position, Some(0));

    // prd, plan, implement, verify; the walk then parks at `review`, which is now position 4.
    approve(&orch, run, 4).await;
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.position, step.phase_name.as_str(), step.status))
            .collect::<Vec<_>>(),
        [
            (0, "prd", StepStatus::Done),
            (1, "plan", StepStatus::Done),
            (2, "implement", StepStatus::Done),
            (3, "verify", StepStatus::Done),
            (4, "review", StepStatus::AwaitingApproval),
        ],
        "the inserted position is walked like any other"
    );

    let (_, rest) = answer(
        &orch,
        run,
        GateAnswer::Rejected {
            note: "no tests".to_owned(),
        },
    )
    .await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::AwaitingApproval, Some(2), None),
        "the loop resumed at `implement`, three positions back"
    );

    let steps = steps_of(&orch, run).await;
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.position, step.attempt, step.status))
            .collect::<Vec<_>>(),
        [
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Done),
            (2, 1, StepStatus::Superseded),
            (2, 2, StepStatus::AwaitingApproval),
            (3, 1, StepStatus::Superseded),
            (4, 1, StepStatus::Cancelled),
        ],
        "the whole chain retires: the intermediate `verify` is superseded with the implement it \
         depends on, and only the rejecting review — which is `failed` — takes the cancel"
    );

    // implement 2, verify 2; then the second review parks and approving it finishes the run.
    approve(&orch, run, 2).await;
    let rest = approve(&orch, run, 1).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::Done, None, None)
    );

    let steps = steps_of(&orch, run).await;
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.position, step.attempt, step.status))
            .collect::<Vec<_>>(),
        [
            // MOD-164 D11: the run ends with its capture row, skipped (no light model).
            (-4, 1, StepStatus::Done),
            (0, 1, StepStatus::Done),
            (1, 1, StepStatus::Done),
            (2, 1, StepStatus::Superseded),
            (2, 2, StepStatus::Done),
            (3, 1, StepStatus::Superseded),
            (3, 2, StepStatus::Done),
            (4, 1, StepStatus::Cancelled),
            (4, 2, StepStatus::Done),
        ],
        "each re-run position takes its own `attempt + 1`, which is what keeps \
         `UNIQUE (run_id, position, attempt, fanout_index)` out of the way (plan D5)"
    );
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::Done);
}

/// ANA-2 `:437-443` through plan D30's verifier: a `verify_command` that exits non-zero settles
/// the step `failed`, and under a `never` gate with no retry budget that fails the run.
///
/// The two columns and the row are asserted together because they are three different claims: the
/// step's `verify_outcome`/`verify_exit_code` are what §4.2's settle reads, and the `command_run`
/// row is where the output lives for milestone 4's `verify_failure` prompt section (plan D32). The
/// row's `status` is `done` and not `failed` — the command *ran*, and produced a verdict.
pub(super) async fn verify_fail_settles_failed<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "prd" {
            phase.gate = Gate::Never;
            phase.retry_limit = 0;
            phase.verify_command = Some("cargo test".to_owned());
        }
    })
    .await;
    orch.verifier().script_report(FakeVerifier::fail(1));

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::Failed, Some(0)),
        "a `never` gate with no budget ends the run on the failed settle"
    );
    assert_eq!(
        run_of(&orch, run).await.failure.as_deref(),
        Some("verify_outcome: fail"),
        "`StepFailure::VerifyFailed` has no plan D12 word, so its own sentence is the run's"
    );

    let steps = steps_of(&orch, run).await;
    let step = at(&steps, 0, 1);
    assert_eq!(
        (step.status, step.verify_outcome, step.verify_exit_code),
        (StepStatus::Failed, Some(VerifyOutcome::Fail), Some(1)),
        "both columns stop being hard-coded `None` this milestone"
    );

    let rows = command_runs_of(&orch, step.id).await;
    assert_eq!(rows.len(), 1, "one verify, one row: {rows:?}");
    assert_eq!(
        (
            rows[0].class.as_str(),
            rows[0].command.as_str(),
            rows[0].status,
            rows[0].exit_code
        ),
        ("verify", "cargo test", CommandRunStatus::Done, Some(1)),
        "a command that ran and failed is a `done` row (plan D31)"
    );
}

/// ANA-2 `:443`: `unavailable` never fails a step — and its `command_run` row is `failed`, which
/// is the one place the two vocabularies deliberately disagree.
///
/// `prd` is `always`-gated in the seed, so the walk parks at position 0 either way; what this case
/// pins is that the settle read `Ok` and not `Failed` on the way there, and that the reason a
/// human reads is in `command_run.output`.
pub(super) async fn verify_unavailable_never_fails<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    repoint(&orch, ids::HTUI_FEAT_3, |phase| {
        if phase.name == "prd" {
            phase.verify_command = Some("cargo test".to_owned());
        }
    })
    .await;
    orch.verifier()
        .script_report(FakeVerifier::unavailable("no `sh` on PATH"));

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::AwaitingApproval, Some(0), None),
        "the `always` gate parked; nothing failed"
    );

    let steps = steps_of(&orch, run).await;
    let step = at(&steps, 0, 1);
    assert_eq!(
        (step.status, step.verify_outcome, step.verify_exit_code),
        (
            StepStatus::AwaitingApproval,
            Some(VerifyOutcome::Unavailable),
            None
        ),
        "an `unavailable` verify has no exit code and does not fail the step"
    );

    let rows = command_runs_of(&orch, step.id).await;
    assert_eq!(rows.len(), 1, "one verify, one row: {rows:?}");
    assert_eq!(
        (rows[0].status, rows[0].exit_code, rows[0].output.as_deref()),
        (CommandRunStatus::Failed, None, Some("no `sh` on PATH")),
        "a command that could not run is a `failed` row carrying its reason (plan D31)"
    );
}

/// ANA-2 §12 criterion 13 (`docs/ANA-2.md:2120`) minus its filesystem half: `CancelRun` ends the
/// run, cancels every step that had not settled, frees the item, and cleans up **once**.
///
/// The trees are `tests/gix_isolator.rs`'s to assert — the fake makes none — so what this case
/// pins is the shape of the command: which statuses it is legal from, what it moves, and that the
/// cleanup plan D36 hangs on every terminal `finish_run` hangs on this one too.
pub(super) async fn cancel_cleans_up_once<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0)),
        "`prd` is `always`-gated in the seed, so the walk parks there"
    );

    let outcome = orch
        .dispatch(Command::CancelRun { run })
        .await
        .expect("a parked run is cancellable");
    let CommandOutcome::Cancelled { rest } = outcome else {
        panic!("`CancelRun` answers `Cancelled`, not {outcome:?}");
    };
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::Cancelled, Some(0), None),
        "a cancel is a human's decision and not a failure"
    );

    assert_eq!(run_of(&orch, run).await.status, RunStatus::Cancelled);
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.position, step.status))
            .collect::<Vec<_>>(),
        [(0, StepStatus::Cancelled)],
        "every step that had not settled goes with the run"
    );
    assert_eq!(
        item_of(&orch, ids::HTUI_FEAT_3).await.status,
        Status::Open,
        "`finish_run` writes no item; it stays `open` (plan D7, MOD-144)"
    );
    assert_eq!(
        harness_cleanups(&orch),
        1,
        "plan D45 ends with plan D36's cleanup, once"
    );

    let refused = orch
        .dispatch(Command::CancelRun { run })
        .await
        .expect_err("a cancelled run is not cancellable again");
    assert!(
        matches!(
            &refused,
            EngineError::RunStatus {
                status: RunStatus::Cancelled,
                expected: "queued | running | awaiting_approval | stopped | waiting",
                ..
            }
        ),
        "{refused}"
    );
    assert_eq!(
        harness_cleanups(&orch),
        1,
        "the refusal wrote nothing, cleanup included"
    );
}

/// The isolator's cleanup count, named once so the case above reads as one claim per line.
pub(super) fn harness_cleanups<O: Orchestrate>(orch: &O) -> u32 {
    orch.isolator().cleanups()
}
