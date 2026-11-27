//! Interrupt, step law, settle, gate answers, fan-out selection, trees, verify, documents,
//! close-out law and transitions.

use super::*;

/// Plan D89: `interrupt_step` is a compare-and-set on `running`. It writes `failed`, the note and
/// the first `finished_at`, and leaves `gate_outcome` `NULL`, because a crash is not a gate
/// answer. On any other status it writes nothing at all.
pub(super) async fn interrupt_step_is_a_cas_on_running<S: WriteStore>(store: &S) {
    const CASE: &str = "interrupt_step_is_a_cas_on_running";
    let at = seam_clock();
    let run = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new()))
        .await
        .expect(CASE)
        .id;
    let running = |position: i32| {
        let spec = new_run_step(run, position, 1, 0);
        let id = spec.id;
        async move {
            store.create_step(spec).await.expect(CASE);
            assert!(
                store
                    .transition_step(id, StepStatus::Pending, StepStatus::Running, at)
                    .await
                    .expect(CASE),
                "{CASE}: pending -> running is a sanctioned move"
            );
            id
        }
    };

    let step = running(0).await;
    let later = at + TimeDelta::minutes(1);
    assert!(
        store
            .interrupt_step(step, "interrupted", later)
            .await
            .expect(CASE),
        "{CASE}: a running step is interrupted"
    );
    let interrupted = step_row(CASE, store, run, step).await;
    assert_eq!(
        (
            interrupted.status,
            interrupted.gate_note.as_deref(),
            interrupted.gate_outcome,
            interrupted.finished_at,
        ),
        (StepStatus::Failed, Some("interrupted"), None, Some(later)),
        "{CASE}: failed, the note, no gate outcome, and the caller's instant"
    );
    assert!(
        !store
            .interrupt_step(step, "interrupted", later + TimeDelta::minutes(1))
            .await
            .expect(CASE),
        "{CASE}: a second interruption finds the step no longer running"
    );
    assert_eq!(
        step_row(CASE, store, run, step).await,
        interrupted,
        "{CASE}: and writes nothing"
    );

    let settled = running(1).await;
    store
        .finish_step(
            StepFence::Unleased,
            settled,
            StepOutcome {
                exit_code: Some(0),
                finished_at: at,
                ..StepOutcome::default()
            },
        )
        .await
        .expect(CASE);
    assert!(
        store
            .interrupt_step(settled, "interrupted", later)
            .await
            .expect(CASE),
        "{CASE}: a settled but still running step is interrupted too"
    );
    assert_eq!(
        step_row(CASE, store, run, settled).await.finished_at,
        Some(at),
        "{CASE}: the earlier finished_at is kept (COALESCE)"
    );

    let pending = new_run_step(run, 2, 1, 0);
    let pending_id = pending.id;
    store.create_step(pending).await.expect(CASE);
    let parked = gated_step(CASE, store, new_run_step(run, 3, 1, 0)).await;
    let done = running(4).await;
    assert!(
        store
            .transition_step(done, StepStatus::Running, StepStatus::Done, at)
            .await
            .expect(CASE),
        "{CASE}: running -> done is a sanctioned move"
    );
    for (label, id) in [
        ("pending", pending_id),
        ("awaiting_approval", parked),
        ("done", done),
    ] {
        let before = step_row(CASE, store, run, id).await;
        assert!(
            !store
                .interrupt_step(id, "interrupted", later)
                .await
                .expect(CASE),
            "{CASE}: a {label} step is not running"
        );
        assert_eq!(
            step_row(CASE, store, run, id).await,
            before,
            "{CASE}: the {label} row is untouched"
        );
    }

    let unknown = store
        .interrupt_step(StepId::new(), "interrupted", later)
        .await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an unknown step is NotFound, got {unknown:?}"
    );
}

/// `create_step`, the two compare-and-sets and `supersede_step`, with the order `run_steps`
/// answers in: the judge sorts before its candidates. The `MemStore` twin is
/// `mem.rs::step_creation_and_the_two_compare_and_sets_follow_the_law`.
pub(super) async fn step_create_and_transition_law<S: WriteStore>(store: &S) {
    const CASE: &str = "step_create_and_transition_law";
    let request = new_run_step(ids::RUN_2, 1, 1, 0);
    let step = request.id;
    let created = store.create_step(request).await.expect(CASE);
    assert_eq!(
        created.status,
        StepStatus::Pending,
        "{CASE}: a step starts pending"
    );
    assert_eq!(
        (
            created.started_at,
            created.finished_at,
            created.selected,
            created.gate_outcome,
            created.exit_code,
            created.verify_outcome,
            created.promoted_at,
        ),
        (None, None, None, None, None, None, None),
        "{CASE}: every settle column is NULL on a fresh step"
    );
    assert_eq!(
        step_row(CASE, store, ids::RUN_2, step).await,
        created,
        "{CASE}: the row reads back as `create_step` returned it"
    );

    let repeat = store.create_step(new_run_step(ids::RUN_2, 0, 1, 0)).await;
    assert!(
        matches!(repeat, Err(StoreError::Constraint(_))),
        "{CASE}: (run_id, position, attempt, fanout_index) is unique, got {repeat:?}"
    );
    let orphan = store.create_step(new_run_step(RunId::new(), 9, 1, 0)).await;
    assert!(
        matches!(orphan, Err(StoreError::Constraint(_))),
        "{CASE}: an unknown run is a foreign key refusal, got {orphan:?}"
    );

    let judge = new_run_step(ids::RUN_2, 1, 1, -1);
    let judge_id = judge.id;
    store.create_step(judge).await.expect(CASE);
    assert_eq!(
        store
            .run_steps(ids::RUN_2)
            .await
            .expect(CASE)
            .into_iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        vec![ids::STEP_R2_PRD, judge_id, step],
        "{CASE}: (position, attempt, fanout_index) order puts the judge first"
    );

    let started = seam_clock();
    let finished = started + TimeDelta::minutes(1);
    assert!(
        store
            .transition_step(step, StepStatus::Pending, StepStatus::Running, started)
            .await
            .expect(CASE),
        "{CASE}: pending -> running matches"
    );
    assert_eq!(
        step_row(CASE, store, ids::RUN_2, step).await.started_at,
        Some(started),
        "{CASE}: the move to running stamps started_at"
    );
    assert!(
        store
            .transition_step(step, StepStatus::Running, StepStatus::Done, finished)
            .await
            .expect(CASE),
        "{CASE}: running -> done matches"
    );
    assert_eq!(
        step_row(CASE, store, ids::RUN_2, step).await.finished_at,
        Some(finished),
        "{CASE}: a terminal move stamps finished_at"
    );

    let settled = step_row(CASE, store, ids::RUN_2, step).await;
    let illegal = store
        .transition_step(step, StepStatus::Done, StepStatus::Running, finished)
        .await;
    assert!(
        matches!(illegal, Err(StoreError::Constraint(_))),
        "{CASE}: done reaches only superseded, got {illegal:?}"
    );
    assert_eq!(
        step_row(CASE, store, ids::RUN_2, step).await,
        settled,
        "{CASE}: a refused pair leaves the row byte-identical"
    );
    assert!(
        !store
            .transition_step(step, StepStatus::Pending, StepStatus::Running, finished)
            .await
            .expect(CASE),
        "{CASE}: a stale `from` on a legal pair is Ok(false)"
    );

    assert!(
        store
            .transition_run(ids::RUN_2, RunStatus::Queued, RunStatus::Running, started)
            .await
            .expect(CASE),
        "{CASE}: queued -> running matches"
    );
    assert_eq!(
        run_row(CASE, store, ids::RUN_2).await.started_at,
        Some(started),
        "{CASE}: the run's move to running stamps started_at"
    );
    assert!(
        store
            .transition_run(ids::RUN_2, RunStatus::Running, RunStatus::Done, finished)
            .await
            .expect(CASE),
        "{CASE}: running -> done matches"
    );
    assert_eq!(
        run_row(CASE, store, ids::RUN_2).await.finished_at,
        Some(finished),
        "{CASE}: a terminal run move stamps finished_at"
    );
    let terminal = store
        .transition_run(ids::RUN_2, RunStatus::Done, RunStatus::Queued, finished)
        .await;
    assert!(
        matches!(terminal, Err(StoreError::Constraint(_))),
        "{CASE}: a terminal run reaches nothing, got {terminal:?}"
    );

    let fresh = new_run_step(ids::RUN_2, 2, 1, 0);
    let fresh_id = fresh.id;
    store.create_step(fresh).await.expect(CASE);
    store.supersede_step(fresh_id).await.expect(CASE);
    assert_eq!(
        step_row(CASE, store, ids::RUN_2, fresh_id).await.status,
        StepStatus::Superseded,
        "{CASE}: pending -> superseded is §4.4's loop half"
    );
    store.supersede_step(step).await.expect(CASE);
    let running = new_run_step(ids::RUN_2, 3, 1, 0);
    let running_id = running.id;
    store.create_step(running).await.expect(CASE);
    assert!(
        store
            .transition_step(
                running_id,
                StepStatus::Pending,
                StepStatus::Running,
                started
            )
            .await
            .expect(CASE),
        "{CASE}: the fourth step starts"
    );
    let live = store.supersede_step(running_id).await;
    assert!(
        matches!(live, Err(StoreError::Constraint(_))),
        "{CASE}: running does not reach superseded, got {live:?}"
    );
    assert!(
        store
            .transition_step(
                running_id,
                StepStatus::Running,
                StepStatus::Stopped,
                finished
            )
            .await
            .expect(CASE),
        "{CASE}: running -> stopped matches (MOD-125 D1)"
    );
    store.supersede_step(running_id).await.expect(CASE);
    assert_eq!(
        step_row(CASE, store, ids::RUN_2, running_id).await.status,
        StepStatus::Superseded,
        "{CASE}: stopped -> superseded is M3's fresh-rerun fallback (MOD-125 D1)"
    );
    let gone = store.supersede_step(StepId::new()).await;
    assert!(
        matches!(
            gone,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an unknown step is NotFound, got {gone:?}"
    );

    assert_eq!(
        item_row(CASE, store, ids::HTUI_FEAT_3).await.status,
        Status::Open,
        "{CASE}: no run or step move touches the item row — MOD-144: only close-out, the \
         MissingTags claim and `transition` do"
    );
}

/// `finish_step` writes the settle columns and never `status`; `usage` and `trim_record` `None`
/// leave the column, every other field overwrites. The `MemStore` twin is
/// `mem.rs::finish_step_settles_the_columns_and_leaves_usage_when_it_is_none`.
///
/// Leg (d) is the writer-side half of the three-builder pin: what `finish_step` stores has to come
/// back through the `RunStepSummary` the Runs sub-tab reads, on every backend.
pub(super) async fn finish_step_records_the_settle<S: WriteStore>(store: &S) {
    const CASE: &str = "finish_step_records_the_settle";
    let finished = seam_clock();
    store
        .finish_step(
            StepFence::Unleased,
            ids::STEP_R2_PRD,
            StepOutcome {
                exit_code: Some(0),
                usage: Some(json!({ "input_tokens": 3 })),
                trim_record: Some(json!({ "estimated_after": 11, "sections": [] })),
                verify_outcome: Some(VerifyOutcome::Pass),
                verify_exit_code: Some(0),
                finished_at: finished,
            },
        )
        .await
        .expect(CASE);
    let settled = step_row(CASE, store, ids::RUN_2, ids::STEP_R2_PRD).await;
    assert_eq!(
        settled.status,
        StepStatus::Pending,
        "{CASE}: finish_step never moves status"
    );
    assert_eq!(settled.exit_code, Some(0), "{CASE}: exit_code is written");
    assert_eq!(
        settled.verify_outcome,
        Some(VerifyOutcome::Pass),
        "{CASE}: verify_outcome is written"
    );
    assert_eq!(
        settled.verify_exit_code,
        Some(0),
        "{CASE}: so is its exit code"
    );
    assert_eq!(
        settled.finished_at,
        Some(finished),
        "{CASE}: and the caller's clock"
    );

    store
        .finish_step(
            StepFence::Unleased,
            ids::STEP_R2_PRD,
            StepOutcome {
                exit_code: Some(1),
                finished_at: finished,
                ..StepOutcome::default()
            },
        )
        .await
        .expect(CASE);
    let second = step_row(CASE, store, ids::RUN_2, ids::STEP_R2_PRD).await;
    assert_eq!(second.exit_code, Some(1), "{CASE}: exit_code overwrites");
    assert_eq!(
        second.usage,
        Some(json!({ "input_tokens": 3 })),
        "{CASE}: a None usage leaves the column the summer wrote"
    );
    assert_eq!(
        second.trim_record,
        Some(json!({ "estimated_after": 11, "sections": [] })),
        "{CASE}: a None trim_record leaves the column the assembler wrote"
    );
    assert_eq!(
        second.verify_outcome, None,
        "{CASE}: verify_outcome is not one of the two that leave"
    );

    let unknown = store
        .finish_step(StepFence::Unleased, StepId::new(), StepOutcome::default())
        .await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an unknown step is NotFound, got {unknown:?}"
    );

    let summary = store
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect(CASE)
        .into_iter()
        .find(|row| row.id == ids::RUN_2)
        .unwrap_or_else(|| panic!("{CASE}: FEAT-3 owns RUN_2"));
    let listed = summary
        .steps
        .iter()
        .find(|row| row.id == ids::STEP_R2_PRD)
        .unwrap_or_else(|| panic!("{CASE}: RUN_2's summary lists its step"));
    assert_eq!(
        (
            listed.usage.clone(),
            listed.exit_code,
            listed.verify_outcome,
            listed.selected,
            listed.promoted_at,
        ),
        (
            second.usage.clone(),
            second.exit_code,
            second.verify_outcome,
            second.selected,
            second.promoted_at,
        ),
        "{CASE}: the summary projection and the row agree column for column"
    );
    assert_eq!(
        listed.agent_name.as_deref(),
        Some("claude"),
        "{CASE}: agent_name is denormalised from agent_id on every backend"
    );
}

/// `R-ORCH-2`'s four answers, §4.8's promotion — which lifts the step and its run in one
/// transaction (MOD-144: not the item) — and the refusal note of ANA-2 invariant 7. The
/// `MemStore` twins are
/// `mem.rs::gate_answers_write_their_outcome_and_promotion_lifts_the_step_and_its_run` and
/// `mem.rs::add_note_writes_the_row_and_refuses_every_dangling_reference`.
pub(super) async fn gate_answers_write_their_outcome<S: WriteStore>(store: &S) {
    const CASE: &str = "gate_answers_write_their_outcome";
    let at = seam_clock();
    let approved = gated_step(CASE, store, new_run_step(ids::RUN_2, 1, 1, 0)).await;
    let rejected = gated_step(CASE, store, new_run_step(ids::RUN_2, 2, 1, 0)).await;
    let retried = gated_step(CASE, store, new_run_step(ids::RUN_2, 3, 1, 0)).await;
    let skipped = gated_step(CASE, store, new_run_step(ids::RUN_2, 4, 1, 0)).await;

    assert!(
        store
            .answer_gate(
                approved,
                GateOutcome::Approved,
                Some("looks right".to_owned()),
                at
            )
            .await
            .expect(CASE),
        "{CASE}: an awaiting step takes its answer"
    );
    let row = step_row(CASE, store, ids::RUN_2, approved).await;
    assert_eq!(row.status, StepStatus::Done, "{CASE}: approved -> done");
    assert_eq!(
        row.gate_outcome,
        Some(GateOutcome::Approved),
        "{CASE}: the answer is recorded"
    );
    assert_eq!(
        row.gate_note.as_deref(),
        Some("looks right"),
        "{CASE}: so is the note"
    );
    let listed = store
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect(CASE)
        .into_iter()
        .find(|run| run.id == ids::RUN_2)
        .unwrap_or_else(|| panic!("{CASE}: FEAT-3 owns RUN_2"))
        .steps
        .into_iter()
        .find(|step| step.id == approved)
        .unwrap_or_else(|| panic!("{CASE}: RUN_2 lists the approved step"));
    assert_eq!(
        listed.gate_note.as_deref(),
        Some("looks right"),
        "{CASE}: the summary carries the note the row does"
    );
    assert_eq!(row.finished_at, Some(at), "{CASE}: and the caller's clock");
    assert!(
        !store
            .answer_gate(approved, GateOutcome::Approved, None, at)
            .await
            .expect(CASE),
        "{CASE}: a step that is no longer awaiting cannot be answered twice"
    );

    for (step, outcome, expected) in [
        (rejected, GateOutcome::Rejected, StepStatus::Failed),
        (retried, GateOutcome::Retried, StepStatus::Superseded),
        (skipped, GateOutcome::Skipped, StepStatus::Done),
    ] {
        assert!(
            store
                .answer_gate(step, outcome, None, at)
                .await
                .expect(CASE),
            "{CASE}: {outcome} is answerable"
        );
        assert_eq!(
            step_row(CASE, store, ids::RUN_2, step).await.status,
            expected,
            "{CASE}: {outcome} settles the step at {expected}"
        );
    }
    let unknown = store
        .answer_gate(StepId::new(), GateOutcome::Approved, None, at)
        .await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an unknown step is NotFound, got {unknown:?}"
    );

    assert!(
        store
            .transition_run(ids::RUN_2, RunStatus::Queued, RunStatus::Running, at)
            .await
            .expect(CASE),
        "{CASE}: the run starts"
    );
    store.promote_step(rejected, at).await.expect(CASE);
    let promoted = step_row(CASE, store, ids::RUN_2, rejected).await;
    assert_eq!(
        promoted.status,
        StepStatus::AwaitingApproval,
        "{CASE}: a failed step under a live run is promotable (§4.8)"
    );
    assert_eq!(
        promoted.promoted_at,
        Some(at),
        "{CASE}: promoted_at is stamped"
    );
    assert_eq!(
        run_row(CASE, store, ids::RUN_2).await.status,
        RunStatus::AwaitingApproval,
        "{CASE}: the run is lifted with the step"
    );
    assert_eq!(
        state_of(CASE, store, ids::HTUI_FEAT_3).await,
        ItemState::NeedsYou,
        "{CASE}: and the item reads `needs you` from it (MOD-144: the row is not written)"
    );
    assert_eq!(
        item_row(CASE, store, ids::HTUI_FEAT_3).await.status,
        Status::Open,
        "{CASE}: the item row stays `open`"
    );
    let settled = store.promote_step(approved, at).await;
    assert!(
        matches!(settled, Err(StoreError::Constraint(_))),
        "{CASE}: a done step is not promotable, got {settled:?}"
    );

    let written = store
        .add_note(new_note(ids::HTUI_FEAT_3, ids::USER, Some(rejected)))
        .await
        .expect(CASE);
    assert_eq!(
        store.notes(ids::HTUI_FEAT_3).await.expect(CASE).last(),
        Some(&written),
        "{CASE}: the returned note is the stored note"
    );
    let no_author = store
        .add_note(new_note(ids::HTUI_FEAT_3, UserId::new(), None))
        .await;
    assert!(
        matches!(no_author, Err(StoreError::Constraint(_))),
        "{CASE}: an unknown author is a foreign key refusal, got {no_author:?}"
    );
    let no_item = store
        .add_note(new_note(ItemId::new(), ids::USER, None))
        .await;
    assert!(
        matches!(no_item, Err(StoreError::Constraint(_))),
        "{CASE}: so is an unknown item, got {no_item:?}"
    );
}

/// ANA-2 §4.5's bookkeeping is one transaction (plan D6): a refused winner leaves every candidate
/// exactly as it was, and the selection is what `resolve_inputs` reads afterwards.
///
/// The `MemStore` twins are `mem.rs::select_fanout_settles_every_candidate_or_none` and
/// `mem.rs::resolve_inputs_prefers_this_run_and_skips_a_loser`.
pub(super) async fn select_fanout_is_one_transaction<S: WriteStore>(store: &S) {
    const CASE: &str = "select_fanout_is_one_transaction";
    let at = seam_clock();
    let winner = gated_step(CASE, store, new_run_step(ids::RUN_2, 1, 1, 0)).await;
    let loser = gated_step(CASE, store, new_run_step(ids::RUN_2, 1, 1, 1)).await;
    let failed = gated_step(CASE, store, new_run_step(ids::RUN_2, 1, 1, 2)).await;
    let elsewhere = gated_step(CASE, store, new_run_step(ids::RUN_2, 2, 1, 0)).await;
    let judge = new_run_step(ids::RUN_2, 1, 1, -1);
    let judge_id = judge.id;
    store.create_step(judge).await.expect(CASE);
    assert!(
        store
            .transition_step(judge_id, StepStatus::Pending, StepStatus::Running, at)
            .await
            .expect(CASE),
        "{CASE}: the judge runs"
    );
    assert!(
        store
            .answer_gate(failed, GateOutcome::Rejected, None, at)
            .await
            .expect(CASE),
        "{CASE}: the third candidate fails"
    );

    let before = step_row(CASE, store, ids::RUN_2, loser).await;
    let wrong_slot = store.select_fanout(ids::RUN_2, 1, 1, elsewhere, None).await;
    assert!(
        matches!(wrong_slot, Err(StoreError::Constraint(_))),
        "{CASE}: a winner from another position is refused, got {wrong_slot:?}"
    );
    let absent = store
        .select_fanout(ids::RUN_2, 1, 1, StepId::new(), None)
        .await;
    assert!(
        matches!(
            absent,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an unknown winner is NotFound, got {absent:?}"
    );
    assert_eq!(
        step_row(CASE, store, ids::RUN_2, loser).await,
        before,
        "{CASE}: a refused selection writes nothing at all"
    );

    let by_winner = store
        .write_document(new_document(
            ids::HTUI_FEAT_3,
            "implementation",
            Some(winner),
        ))
        .await
        .expect(CASE);
    let by_loser = store
        .write_document(new_document(
            ids::HTUI_FEAT_3,
            "implementation",
            Some(loser),
        ))
        .await
        .expect(CASE);
    assert_eq!(
        (by_winner.version, by_loser.version),
        (1, 2),
        "{CASE}: the loser holds the higher version, which is what makes (b) a real contrast"
    );

    store
        .select_fanout(ids::RUN_2, 1, 1, winner, Some("shorter diff".to_owned()))
        .await
        .expect(CASE);
    let settled = |id| step_row(CASE, store, ids::RUN_2, id);
    let won = settled(winner).await;
    assert_eq!(
        (won.selected, won.status),
        (Some(true), StepStatus::Done),
        "{CASE}: the winner is selected and done"
    );
    let lost = settled(loser).await;
    assert_eq!(
        (lost.selected, lost.status),
        (Some(false), StepStatus::Superseded),
        "{CASE}: an awaiting loser is superseded"
    );
    let rejected = settled(failed).await;
    assert_eq!(
        (rejected.selected, rejected.status),
        (Some(false), StepStatus::Failed),
        "{CASE}: a failed loser is marked but keeps its status"
    );
    let arbiter = settled(judge_id).await;
    assert_eq!(
        (arbiter.status, arbiter.gate_note.as_deref()),
        (StepStatus::Done, Some("shorter diff")),
        "{CASE}: the judge is settled with the reason"
    );
    assert_eq!(
        settled(elsewhere).await.selected,
        None,
        "{CASE}: another position is not part of this fan-out"
    );

    let resolved = store
        .resolve_inputs(ids::HTUI_FEAT_3, ids::RUN_2, &["implementation".to_owned()])
        .await
        .expect(CASE);
    assert_eq!(
        resolved
            .first()
            .and_then(|row| row.document.as_ref())
            .map(|row| row.id),
        Some(by_winner.id),
        "{CASE}: `selected IS NOT FALSE` skips the loser's higher version"
    );
    assert_eq!(
        store
            .documents_of_kinds(ids::HTUI_FEAT_3, &["implementation".to_owned()])
            .await
            .expect(CASE)
            .first()
            .map(|row| row.id),
        Some(by_loser.id),
        "{CASE}: documents_of_kinds excludes no loser — plan D2's contrast"
    );

    // §4.5's judge-failure path (`docs/ANA-2.md:858-862`): the judge failed, its `gate_note` names
    // why, the run parked at `awaiting_approval` and a human picks. That pick is this method, so
    // the selection may not move the judge `failed -> done` — a pair `StepStatus::can_move_to`
    // rejects — nor replace the reason with its own, which on the human path is `None`. "Nothing
    // is lost" is the sentence being asserted. A second slot because a slot holds one judge.
    let picked = gated_step(CASE, store, new_run_step(ids::RUN_2, 3, 1, 0)).await;
    let beaten = gated_step(CASE, store, new_run_step(ids::RUN_2, 3, 1, 1)).await;
    let broken = gated_step(CASE, store, new_run_step(ids::RUN_2, 3, 1, -1)).await;
    assert!(
        store
            .answer_gate(
                broken,
                GateOutcome::Rejected,
                Some("the verdict block did not parse".to_owned()),
                at,
            )
            .await
            .expect(CASE),
        "{CASE}: the judge fails with the reason in its `gate_note`"
    );

    store
        .select_fanout(ids::RUN_2, 3, 1, picked, None)
        .await
        .expect(CASE);
    let arbiter = settled(broken).await;
    assert_eq!(
        (arbiter.status, arbiter.gate_note.as_deref()),
        (StepStatus::Failed, Some("the verdict block did not parse")),
        "{CASE}: a judge that failed keeps the status and the reason the human picked from"
    );
    assert_eq!(
        (settled(picked).await.selected, settled(picked).await.status),
        (Some(true), StepStatus::Done),
        "{CASE}: the human's winner is settled all the same"
    );
    assert_eq!(
        settled(beaten).await.status,
        StepStatus::Superseded,
        "{CASE}: and so is its loser"
    );

    // MOD-125 M3 (L-7): a backstop for a slot a stop interrupted. A stopped loser is superseded
    // like a pending one, and a stopped judge goes to `superseded`, never `done` (`stopped ->
    // done` is not a move the law sanctions); it records the reason all the same. A fourth slot,
    // since a slot holds one judge.
    let kept = gated_step(CASE, store, new_run_step(ids::RUN_2, 4, 1, 0)).await;
    let halted = stopped_step(CASE, store, new_run_step(ids::RUN_2, 4, 1, 1), at).await;
    let halted_judge = stopped_step(CASE, store, new_run_step(ids::RUN_2, 4, 1, -1), at).await;
    store
        .select_fanout(
            ids::RUN_2,
            4,
            1,
            kept,
            Some("the stop cut it short".to_owned()),
        )
        .await
        .expect(CASE);
    let loser = settled(halted).await;
    assert_eq!(
        (loser.selected, loser.status),
        (Some(false), StepStatus::Superseded),
        "{CASE}: a stopped loser is superseded"
    );
    let judge = settled(halted_judge).await;
    assert_eq!(
        (judge.status, judge.gate_note.as_deref()),
        (StepStatus::Superseded, Some("the stop cut it short")),
        "{CASE}: a stopped judge is superseded, with the reason"
    );
    assert_eq!(
        settled(kept).await.status,
        StepStatus::Done,
        "{CASE}: and the winner is done"
    );

    let listed = store
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect(CASE)
        .into_iter()
        .find(|row| row.id == ids::RUN_2)
        .unwrap_or_else(|| panic!("{CASE}: FEAT-3 owns RUN_2"));
    assert_eq!(
        listed
            .steps
            .iter()
            .find(|row| row.id == winner)
            .and_then(|row| row.selected),
        Some(true),
        "{CASE}: the Runs sub-tab's projection carries the verdict"
    );
}

/// `run_step_tree` and `run_step_commit` upsert on `(run_step_id, repo_id)`, read back in
/// `repo_id` order, and are counted by a project delete — two tables `MemStore` never held before
/// MOD-4 (plan D12). The `MemStore` twin is
/// `mem.rs::trees_and_commits_upsert_on_their_repo_key_and_the_delete_counts_them`; the cascade
/// itself is `pg_criteria.rs::step_tree_rows_cascade_with_their_step` on Postgres.
///
/// The same call also writes `run_step.isolation_path` (ANA-2 `:903`, plan D33), which is why the
/// two repos here are given paths that differ: the column carries **one** path, so the batch has
/// to choose, and a fixture where both rows say the same thing would pass whichever choice the
/// store made. The rule is the primary repo's path, else the lowest `repo_id`'s — the order
/// `step_trees` answers in — and an empty batch leaves the column alone. Read here through
/// `run_steps`, which is the only projection that carries it; the column itself, and the
/// `updated_at` trigger the write has to fire, are
/// `pg_criteria.rs::upsert_step_tree_writes_the_primary_isolation_path`.
pub(super) async fn trees_and_commits_round_trip<S: WriteStore>(store: &S) {
    const CASE: &str = "trees_and_commits_round_trip";
    let core = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", true))
        .await
        .expect(CASE)
        .id;
    let docs = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "docs", false))
        .await
        .expect(CASE)
        .id;
    let (first, second) = if core < docs {
        (core, docs)
    } else {
        (docs, core)
    };

    let tree = |repo: RepoId, dirty: bool| RunStepTree {
        run_step_id: ids::STEP_R2_PRD,
        repo_id: repo,
        mode: Isolation::Worktree,
        path: format!(
            "/srv/trees/prd/{}",
            if repo == core { "core" } else { "docs" }
        ),
        base_ref: "main".to_owned(),
        dirty,
        files_changed: None,
    };
    // `STEP_R2_PRD` belongs to the fixture's `RUN_2`; `run_steps` is the only read that carries
    // `run_step.isolation_path` through the seam.
    let isolation_path = async || -> Option<String> {
        store
            .run_steps(ids::RUN_2)
            .await
            .expect(CASE)
            .into_iter()
            .find(|row| row.id == ids::STEP_R2_PRD)
            .unwrap_or_else(|| panic!("{CASE}: RUN_2 carries STEP_R2_PRD"))
            .isolation_path
    };
    assert_eq!(
        isolation_path().await,
        None,
        "{CASE}: nothing has written the column yet"
    );

    store
        .upsert_step_tree(
            StepFence::Unleased,
            ids::STEP_R2_PRD,
            &[tree(second, false), tree(first, false)],
        )
        .await
        .expect(CASE);
    assert_eq!(
        store
            .step_trees(ids::STEP_R2_PRD)
            .await
            .expect(CASE)
            .iter()
            .map(|row| row.repo_id)
            .collect::<Vec<_>>(),
        vec![first, second],
        "{CASE}: repo_id order regardless of input order"
    );
    assert_eq!(
        isolation_path().await,
        Some("/srv/trees/prd/core".to_owned()),
        "{CASE}: `core` is the primary repo, so its path is the step's (plan D33)"
    );

    store
        .upsert_step_tree(StepFence::Unleased, ids::STEP_R2_PRD, &[tree(first, true)])
        .await
        .expect(CASE);
    assert_eq!(
        isolation_path().await,
        Some(tree(first, true).path),
        "{CASE}: a one-row batch chooses that row, primary or not"
    );
    let trees = store.step_trees(ids::STEP_R2_PRD).await.expect(CASE);
    assert_eq!(
        trees.len(),
        2,
        "{CASE}: the upsert replaced rather than inserted"
    );
    assert!(
        trees.first().is_some_and(|row| row.dirty),
        "{CASE}: and it replaced on the key"
    );
    assert!(
        trees.iter().all(|row| row.files_changed.is_none()),
        "{CASE}: no folder was synced, so `files_changed` reads back None (MOD-145 P3)"
    );

    let stray = RunStepTree {
        run_step_id: ids::STEP_PLAN,
        ..tree(first, false)
    };
    let foreign = store
        .upsert_step_tree(StepFence::Unleased, ids::STEP_R2_PRD, &[stray])
        .await;
    assert!(
        matches!(foreign, Err(StoreError::Constraint(_))),
        "{CASE}: a row naming another step is refused, got {foreign:?}"
    );
    let no_repo = store
        .upsert_step_tree(
            StepFence::Unleased,
            ids::STEP_R2_PRD,
            &[tree(RepoId::new(), false)],
        )
        .await;
    assert!(
        matches!(no_repo, Err(StoreError::Constraint(_))),
        "{CASE}: an unknown repo is a foreign key refusal, got {no_repo:?}"
    );
    assert_eq!(
        store.step_trees(ids::STEP_R2_PRD).await.expect(CASE).len(),
        2,
        "{CASE}: neither refusal wrote a row"
    );
    let no_step = store
        .upsert_step_tree(StepFence::Unleased, StepId::new(), &[])
        .await;
    assert!(
        matches!(
            no_step,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an empty slice still checks the step, got {no_step:?}"
    );
    // Plan D14 once more, on the combination the two legs above never reach together: the step is
    // looked up before the batch is judged, so an unknown step carrying a stray row is `NotFound`
    // and not the `Constraint` the row alone would earn.
    let stray_on_no_step = store
        .upsert_step_tree(
            StepFence::Unleased,
            StepId::new(),
            &[RunStepTree {
                run_step_id: ids::STEP_PLAN,
                ..tree(first, false)
            }],
        )
        .await;
    assert!(
        matches!(
            stray_on_no_step,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: D14 — the step is looked up before the batch is judged, got {stray_on_no_step:?}"
    );
    store
        .upsert_step_tree(StepFence::Unleased, ids::STEP_R2_PRD, &[])
        .await
        .expect(CASE);
    assert_eq!(
        isolation_path().await,
        Some(tree(first, true).path),
        "{CASE}: an empty batch names no tree, so it leaves the column alone (plan D33)"
    );

    let commit = |repo: RepoId, after: Option<&str>| RunStepCommit {
        run_step_id: ids::STEP_R2_PRD,
        repo_id: repo,
        before_hash: "0000000000000000000000000000000000000000".to_owned(),
        after_hash: after.map(ToOwned::to_owned),
    };
    store
        .record_commits(
            StepFence::Unleased,
            ids::STEP_R2_PRD,
            &[commit(second, None), commit(first, None)],
        )
        .await
        .expect(CASE);
    store
        .record_commits(
            StepFence::Unleased,
            ids::STEP_R2_PRD,
            &[commit(first, Some("deadbeef"))],
        )
        .await
        .expect(CASE);
    let commits = store.step_commits(ids::STEP_R2_PRD).await.expect(CASE);
    assert_eq!(
        commits.iter().map(|row| row.repo_id).collect::<Vec<_>>(),
        vec![first, second],
        "{CASE}: repo_id order, and still two rows"
    );
    assert_eq!(
        commits.first().and_then(|row| row.after_hash.as_deref()),
        Some("deadbeef"),
        "{CASE}: after_hash None then Some is an update, not a second row"
    );
    let stray_commit = RunStepCommit {
        run_step_id: ids::STEP_PLAN,
        ..commit(first, None)
    };
    let foreign_commit = store
        .record_commits(StepFence::Unleased, ids::STEP_R2_PRD, &[stray_commit])
        .await;
    assert!(
        matches!(foreign_commit, Err(StoreError::Constraint(_))),
        "{CASE}: a commit row naming another step is refused, got {foreign_commit:?}"
    );
    let no_commit_repo = store
        .record_commits(
            StepFence::Unleased,
            ids::STEP_R2_PRD,
            &[commit(RepoId::new(), None)],
        )
        .await;
    assert!(
        matches!(no_commit_repo, Err(StoreError::Constraint(_))),
        "{CASE}: an unknown repo is a foreign key refusal, got {no_commit_repo:?}"
    );
    let no_commit_step = store
        .record_commits(StepFence::Unleased, StepId::new(), &[])
        .await;
    assert!(
        matches!(
            no_commit_step,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an empty slice still checks the step, got {no_commit_step:?}"
    );
    let stray_commit_on_no_step = store
        .record_commits(
            StepFence::Unleased,
            StepId::new(),
            &[RunStepCommit {
                run_step_id: ids::STEP_PLAN,
                ..commit(first, None)
            }],
        )
        .await;
    assert!(
        matches!(
            stray_commit_on_no_step,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: D14 holds for commits too, got {stray_commit_on_no_step:?}"
    );
    store
        .record_commits(StepFence::Unleased, ids::STEP_R2_PRD, &[])
        .await
        .expect(CASE);

    let reach = store
        .delete_reach(DeleteTarget::Project(ids::PROJECT_HTUI))
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the fixture project exists"));
    assert_eq!(
        (reach.run_step_trees, reach.run_step_commits),
        (2, 2),
        "{CASE}: the delete counts both tables (plan D12)"
    );
    let taken = store.delete_project(ids::PROJECT_HTUI).await.expect(CASE);
    assert_eq!(taken, reach, "{CASE}: the report equals the act");
    assert!(
        store
            .step_trees(ids::STEP_R2_PRD)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: the tree rows went with their step"
    );
    assert!(
        store
            .step_commits(ids::STEP_R2_PRD)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: and so did the commit rows"
    );
}

/// ANA-2 §4.2's verify report, in the table that holds it (plan D31): one `command_run` row per
/// run of a step's `verify_command`, written whole by the caller and read back in `queued_at`
/// order rather than insertion order.
///
/// `record_command_run` takes every column, `queued_at` included, for the reason blueprint F-S
/// gives the rest of the §8 writers: the row is the durable input of a later `verify_failure`
/// render, so the instants have to be the orchestrator's own and not two servers' clocks.
/// `command_runs` is a total read - an unknown step is an empty answer, never `NotFound` - which
/// is what lets the Runs tab ask for a step it has not yet seen written.
///
/// The refusals are asserted by variant and by the table name the sentence carries, not by the
/// whole sentence: `MemStore` speaks [`references_no_row`](crate::store::traits::references_no_row)
/// and [`already_exists`](crate::store::traits::already_exists) while Postgres speaks its own
/// constraint names, and the only thing both are obliged to agree on is that the input was
/// refused and which table refused it. The Postgres-only halves - a 70 KiB `output` byte for
/// byte, and the column widths - are
/// `pg_criteria.rs::command_run_round_trips_and_orders_by_queued_at`.
pub(super) async fn verify_run_is_recorded<S: WriteStore>(store: &S) {
    const CASE: &str = "verify_run_is_recorded";
    let t0 = seam_clock();

    let first = NewCommandRun {
        id: CommandRunId::new(),
        run_step_id: ids::STEP_R2_PRD,
        box_id: ids::BOX,
        class: "verify".to_owned(),
        command: "cargo test".to_owned(),
        cwd: "/srv/trees/prd/core".to_owned(),
        status: CommandRunStatus::Done,
        exit_code: Some(0),
        output: Some("ok".to_owned()),
        queued_at: t0,
        started_at: Some(t0),
        finished_at: Some(t0 + TimeDelta::seconds(1)),
    };
    let written = store.record_command_run(first.clone()).await.expect(CASE);
    assert_eq!(
        written,
        CommandRun {
            id: first.id,
            run_step_id: first.run_step_id,
            box_id: first.box_id,
            class: first.class.clone(),
            command: first.command.clone(),
            cwd: first.cwd.clone(),
            status: first.status,
            exit_code: first.exit_code,
            output: first.output.clone(),
            queued_at: first.queued_at,
            started_at: first.started_at,
            finished_at: first.finished_at,
        },
        "{CASE}: every column is the caller's, handed straight back"
    );

    // Leg 2: a second row queued *earlier* than the first, written second. The read is ordered by
    // `queued_at`, so it comes out first — insertion order would put it last.
    let second = NewCommandRun {
        id: CommandRunId::new(),
        status: CommandRunStatus::Failed,
        exit_code: None,
        output: Some("no `sh` on PATH".to_owned()),
        queued_at: t0 - TimeDelta::seconds(1),
        started_at: None,
        finished_at: None,
        ..first.clone()
    };
    store.record_command_run(second.clone()).await.expect(CASE);
    let rows = store.command_runs(ids::STEP_R2_PRD).await.expect(CASE);
    assert_eq!(
        rows.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![second.id, first.id],
        "{CASE}: `(queued_at, id)` order, not insertion order"
    );
    assert_eq!(
        rows.first().map(|row| row.status),
        Some(CommandRunStatus::Failed),
        "{CASE}: and a `failed` row keeps its status through the round trip"
    );
    assert_eq!(
        rows.first().and_then(|row| row.output.as_deref()),
        Some("no `sh` on PATH"),
        "{CASE}: ANA-2 §4.2's `unavailable` reason survives as the row's output"
    );

    // Leg 3: the read is total. A step with no rows and a step that does not exist both answer
    // `Ok(vec![])`.
    assert!(
        store
            .command_runs(ids::STEP_PLAN)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: a step with no command runs reads empty"
    );
    assert!(
        store
            .command_runs(StepId::new())
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: and so does a step id nothing has, never `NotFound`"
    );

    // Leg 4: the step is looked up before the box, so an input wrong in both ways is `NotFound`
    // and not the `Constraint` the box alone would earn.
    let no_step = store
        .record_command_run(NewCommandRun {
            id: CommandRunId::new(),
            run_step_id: StepId::new(),
            box_id: BoxId::new(),
            ..first.clone()
        })
        .await;
    assert!(
        matches!(
            no_step,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: the step is checked first, got {no_step:?}"
    );

    // Leg 5: an unknown box is the foreign key's refusal, and the sentence names the table.
    let no_box = store
        .record_command_run(NewCommandRun {
            id: CommandRunId::new(),
            box_id: BoxId::new(),
            ..first.clone()
        })
        .await;
    assert!(
        matches!(&no_box, Err(StoreError::Constraint(text)) if text.contains("command_run")),
        "{CASE}: an unknown box is a foreign key refusal naming the table, got {no_box:?}"
    );

    // Leg 6: the id is the caller's, so writing it twice is a duplicate key.
    let duplicate = store.record_command_run(first.clone()).await;
    assert!(
        matches!(&duplicate, Err(StoreError::Constraint(text)) if text.contains("command_run")),
        "{CASE}: a second row under the same id is refused, got {duplicate:?}"
    );

    assert_eq!(
        store
            .command_runs(ids::STEP_R2_PRD)
            .await
            .expect(CASE)
            .len(),
        2,
        "{CASE}: neither refusal wrote a row"
    );

    // Leg 7: the table is part of what a project delete takes, and was a hard-coded `0` on
    // `MemStore` until this milestone gave it rows to count (review L1).
    let reach = store
        .delete_reach(DeleteTarget::Project(ids::PROJECT_HTUI))
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the fixture project exists"));
    assert_eq!(
        reach.command_runs, 2,
        "{CASE}: both rows are counted under the step's project"
    );
    let taken = store.delete_project(ids::PROJECT_HTUI).await.expect(CASE);
    assert_eq!(taken, reach, "{CASE}: the report equals the act");
    assert!(
        store
            .command_runs(ids::STEP_R2_PRD)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: and the rows went with their step"
    );
}

/// The version is allocated per `(item, kind)` inside the transaction (plan D6), and ANA-2 §4.2's
/// resolver, as amended by MOD-73, answers the newer of the step-produced pick (this run's output
/// when it has one, else another run's) and the latest hand-written version.
///
/// The `MemStore` twin is `mem.rs::write_document_allocates_the_next_version_of_its_kind`; the
/// thing only Postgres can show — that two concurrent writers cannot allocate the same version —
/// is `pg_criteria.rs::document_versions_do_not_collide_under_contention`.
pub(super) async fn write_document_allocates_its_version<S: WriteStore>(store: &S) {
    const CASE: &str = "write_document_allocates_its_version";
    let third = store
        .write_document(new_document(ids::HTUI_FEAT_1, "plan", Some(ids::STEP_PLAN)))
        .await
        .expect(CASE);
    assert_eq!(third.version, 3, "{CASE}: the fixture holds plan v1 and v2");
    let fourth = store
        .write_document(new_document(ids::HTUI_FEAT_1, "plan", None))
        .await
        .expect(CASE);
    assert_eq!(
        fourth.version, 4,
        "{CASE}: the next call takes the next number"
    );
    let fresh = store
        .write_document(new_document(ids::HTUI_FEAT_1, "review", None))
        .await
        .expect(CASE);
    assert_eq!(fresh.version, 1, "{CASE}: a kind with no rows starts at 1");
    let heads = store.documents(ids::HTUI_FEAT_1).await.expect(CASE);
    for id in [third.id, fourth.id, fresh.id] {
        assert!(
            heads.iter().any(|head| head.id == id),
            "{CASE}: {id} is listed among the item's documents"
        );
    }

    let no_item = store
        .write_document(new_document(ItemId::new(), "plan", None))
        .await;
    assert!(
        matches!(no_item, Err(StoreError::NotFound { entity: "item", .. })),
        "{CASE}: an unknown item is NotFound, got {no_item:?}"
    );
    let no_step = store
        .write_document(new_document(ids::HTUI_FEAT_1, "plan", Some(StepId::new())))
        .await;
    assert!(
        matches!(no_step, Err(StoreError::Constraint(_))),
        "{CASE}: an unknown producing step is a foreign key refusal, got {no_step:?}"
    );
    let duplicate = store
        .write_document(NewDocument {
            id: third.id,
            ..new_document(ids::HTUI_FEAT_1, "plan", None)
        })
        .await;
    assert!(
        matches!(duplicate, Err(StoreError::Constraint(_))),
        "{CASE}: a duplicate id is Constraint, got {duplicate:?}"
    );

    // The preference leg (MOD-73 plan D2): two runs of one item, each with a step, and a
    // hand-written version between their outputs. Nothing here is a fan-out loser, so
    // `selected IS NOT FALSE` admits every row and the two arms decide.
    let second_run = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new()))
        .await
        .expect(CASE)
        .id;
    // MOD-144: one live graph run per item, so the second run ends before the third starts.
    store
        .finish_run(second_run, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);
    let third_run = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new()))
        .await
        .expect(CASE)
        .id;
    let step_of_second = new_run_step(second_run, 0, 1, 0);
    let second_step = step_of_second.id;
    store.create_step(step_of_second).await.expect(CASE);
    let step_of_third = new_run_step(third_run, 0, 1, 0);
    let third_step = step_of_third.id;
    store.create_step(step_of_third).await.expect(CASE);

    let by_second = store
        .write_document(new_document(ids::HTUI_ANA_2, "research", Some(second_step)))
        .await
        .expect(CASE);
    let by_hand = store
        .write_document(new_document(ids::HTUI_ANA_2, "research", None))
        .await
        .expect(CASE);
    let by_third = store
        .write_document(new_document(ids::HTUI_ANA_2, "research", Some(third_step)))
        .await
        .expect(CASE);
    assert_eq!(
        (by_second.version, by_hand.version, by_third.version),
        (1, 2, 3),
        "{CASE}: the hand-written version sits between the two runs' outputs, so both arms bite"
    );

    let picked = |run| async move {
        store
            .resolve_inputs(ids::HTUI_ANA_2, run, &["research".to_owned()])
            .await
            .expect(CASE)
            .first()
            .and_then(|row| row.document.as_ref())
            .map(|row| row.id)
    };
    assert_eq!(
        picked(second_run).await,
        Some(by_hand.id),
        "{CASE}: a hand-written version newer than this run's output wins, and this run's v1 \
         was the step-produced pick over the other run's v3"
    );
    assert_eq!(
        picked(third_run).await,
        Some(by_third.id),
        "{CASE}: this run's output newer than the hand-written version wins"
    );
    assert_eq!(
        picked(ids::RUN_1).await,
        Some(by_third.id),
        "{CASE}: for a third run, the newer of another run's output and the hand-written version \
         wins"
    );
    assert_eq!(
        store
            .documents_of_kinds(ids::HTUI_ANA_2, &["research".to_owned()])
            .await
            .expect(CASE)
            .first()
            .map(|row| row.id),
        Some(by_third.id),
        "{CASE}: documents_of_kinds ranks by version alone — plan D2's contrast with \
         second_run's pick"
    );

    let later_hand = store
        .write_document(new_document(ids::HTUI_ANA_2, "research", None))
        .await
        .expect(CASE);
    assert_eq!(
        later_hand.version, 4,
        "{CASE}: the next call takes the next number"
    );
    for run in [second_run, third_run, ids::RUN_1] {
        assert_eq!(
            picked(run).await,
            Some(later_hand.id),
            "{CASE}: a hand-written v4 is newer than every run's output, so {run} reads it"
        );
    }
    let with_gap = store
        .resolve_inputs(
            ids::HTUI_ANA_2,
            second_run,
            &["research".to_owned(), "nope".to_owned()],
        )
        .await
        .expect(CASE);
    assert_eq!(
        with_gap
            .iter()
            .map(|row| row.kind.as_str())
            .collect::<Vec<_>>(),
        vec!["research", "nope"],
        "{CASE}: one entry per requested kind, in request order"
    );
    assert!(
        with_gap.get(1).is_some_and(|row| row.document.is_none()),
        "{CASE}: a kind the item has no eligible row for is carried as None (blueprint F-O)"
    );
}

/// `R-TUI-9`'s close-out is one transaction, refused while any run of the item is active. The
/// `MemStore` twin is `mem.rs::close_out_refuses_a_live_run_and_otherwise_writes_all_three_effects`.
pub(super) async fn close_out_refuses_a_live_run<S: WriteStore>(store: &S) {
    const CASE: &str = "close_out_refuses_a_live_run";
    let repo = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", true))
        .await
        .expect(CASE)
        .id;
    let commits = [RunStepCommit {
        run_step_id: ids::STEP_IMPL,
        repo_id: repo,
        before_hash: "0000000000000000000000000000000000000000".to_owned(),
        after_hash: Some("deadbeef".to_owned()),
    }];

    let live = store
        .close_out(
            ids::HTUI_FEAT_3,
            Resolution::Withdrawn,
            None,
            new_document(ids::HTUI_FEAT_3, "summary", None),
            &[],
        )
        .await;
    let StoreError::Constraint(sentence) = live.expect_err(&format!(
        "{CASE}: FEAT-3 still owns the queued RUN_2, so it cannot be closed out"
    )) else {
        panic!("{CASE}: a live run is Constraint, not NotFound")
    };
    assert!(
        sentence.contains(&ids::RUN_2.to_string()),
        "{CASE}: the refusal names the run that is in the way, got `{sentence}`"
    );
    assert!(
        store
            .documents(ids::HTUI_FEAT_3)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: the refusal wrote no summary"
    );
    assert_eq!(
        state_of(CASE, store, ids::HTUI_FEAT_3).await,
        ItemState::Queued,
        "{CASE}: nor moved the item"
    );
    // MOD-144: FEAT-3's row is `open`, so the law alone would close it as `withdrawn`; the live
    // run refuses it first.
    assert_eq!(
        item_row(CASE, store, ids::HTUI_FEAT_3).await.status,
        Status::Open,
        "{CASE}: the item row is `open` under its live run"
    );

    // MOD-125 D2: a stopped run is live, it keeps its trees and branch, so it refuses too.
    let at = seam_clock();
    for (from, to) in [
        (RunStatus::Queued, RunStatus::Running),
        (RunStatus::Running, RunStatus::Stopped),
    ] {
        assert!(
            store
                .transition_run(ids::RUN_2, from, to, at)
                .await
                .expect(CASE),
            "{CASE}: RUN_2 {from} -> {to}"
        );
    }
    let stopped = store
        .close_out(
            ids::HTUI_FEAT_3,
            Resolution::Withdrawn,
            None,
            new_document(ids::HTUI_FEAT_3, "summary", None),
            &[],
        )
        .await;
    assert!(
        matches!(&stopped, Err(StoreError::Constraint(sentence))
            if sentence.contains(&ids::RUN_2.to_string())),
        "{CASE}: a stopped run refuses the close-out like any live run, got {stopped:?}"
    );
    assert_eq!(
        item_row(CASE, store, ids::HTUI_FEAT_3).await.status,
        Status::Open,
        "{CASE}: and the item stays open"
    );
    // `stopped -> failed` is the law's (MOD-125 D1), so `fail_run`'s compare-and-set takes it.
    store.fail_run(ids::RUN_2, "boom", at).await.expect(CASE);
    let failed = run_row(CASE, store, ids::RUN_2).await;
    assert_eq!(
        (failed.status, failed.finished_at),
        (RunStatus::Failed, Some(at)),
        "{CASE}: a stopped run fails, stamped from the caller's clock"
    );

    // MOD-144: FEAT-1's rework run RUN_4 is live too; cancelling it leaves RUN_1 `done` latest,
    // so the guards below are the ones asked and FEAT-1 is finished.
    store
        .finish_run(ids::RUN_4, RunStatus::Cancelled, None, at)
        .await
        .expect(CASE);
    for (item, resolution, summary, why) in [
        (
            ids::HTUI_ANA_2,
            Resolution::Done,
            new_document(ids::HTUI_ANA_2, "summary", None),
            "open does not close as done (ANA-11 §4.2)",
        ),
        (
            ids::HTUI_FEAT_1,
            Resolution::Done,
            new_document(ids::HTUI_FEAT_1, "plan", None),
            "the document must be a summary",
        ),
        (
            ids::HTUI_FEAT_1,
            Resolution::Done,
            new_document(ids::HTUI_ANA_2, "summary", None),
            "the summary must name the item being closed",
        ),
    ] {
        let refused = store.close_out(item, resolution, None, summary, &[]).await;
        assert!(
            matches!(refused, Err(StoreError::Constraint(_))),
            "{CASE}: {why}, got {refused:?}"
        );
    }
    let unknown = store
        .close_out(
            ItemId::new(),
            Resolution::Withdrawn,
            None,
            new_document(ItemId::new(), "summary", None),
            &[],
        )
        .await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "item", .. })),
        "{CASE}: an unknown item is NotFound, got {unknown:?}"
    );
    assert_eq!(
        store.documents(ids::HTUI_FEAT_1).await.expect(CASE).len(),
        3,
        "{CASE}: no refusal wrote a document"
    );

    assert_eq!(
        state_of(CASE, store, ids::HTUI_FEAT_1).await,
        ItemState::Done,
        "{CASE}: FEAT-1 is finished before it is closed"
    );
    let written = store
        .close_out(
            ids::HTUI_FEAT_1,
            Resolution::Done,
            None,
            new_document(ids::HTUI_FEAT_1, "summary", None),
            &commits,
        )
        .await
        .expect(CASE);
    assert_eq!(written.version, 1, "{CASE}: the first summary of the item");
    let closed = item_row(CASE, store, ids::HTUI_FEAT_1).await;
    assert_eq!(closed.status, Status::Closed, "{CASE}: the item is closed");
    assert_eq!(
        closed.resolution,
        Some(Resolution::Done),
        "{CASE}: as the resolution it was handed"
    );
    assert!(
        closed.closed_at.is_some(),
        "{CASE}: close-out stamps closed_at"
    );
    assert_eq!(
        store
            .step_commits(ids::STEP_IMPL)
            .await
            .expect(CASE)
            .iter()
            .map(|row| row.repo_id)
            .collect::<Vec<_>>(),
        vec![repo],
        "{CASE}: the close-out's commits landed on their own step"
    );
}

/// Every pair ANA-2 §4.3 leaves out is [`StoreError::Constraint`] with no write, on all three
/// tables — and plan D14's precedence holds: an unknown id is `NotFound` even when the pair is
/// also illegal. `mem.rs::supersede_and_fail_run_refuse_what_the_law_forbids` covers the same
/// ground for `fail_run` on `MemStore`.
pub(super) async fn illegal_transitions_are_constraint<S: WriteStore>(store: &S) {
    const CASE: &str = "illegal_transitions_are_constraint";

    // MOD-144: `open <-> blocked` is the whole item table; the second pair makes `blocked` a
    // `from` too, so every refused target of both is asked (`closed` among them, MOD-38 PRD D1).
    for (from, to) in [
        (Status::Open, Status::Blocked),
        (Status::Blocked, Status::Open),
    ] {
        let before = item_row(CASE, store, ids::HTUI_ANA_2).await;
        assert_eq!(before.status, from, "{CASE}: the item is driven to {from}");
        for target in Status::ALL.iter().copied() {
            if from.can_move_to(target) {
                continue;
            }
            let refused = store.transition(ids::HTUI_ANA_2, from, target).await;
            assert!(
                matches!(refused, Err(StoreError::Constraint(_))),
                "{CASE}: item {from} -> {target} is outside §4.3, got {refused:?}"
            );
        }
        assert_eq!(
            item_row(CASE, store, ids::HTUI_ANA_2).await,
            before,
            "{CASE}: every refused item pair left the row byte-identical"
        );
        assert!(
            store
                .transition(ids::HTUI_ANA_2, from, to)
                .await
                .expect(CASE),
            "{CASE}: {from} -> {to} is the sanctioned step on"
        );
    }

    let at = seam_clock();
    for (from, to) in [
        (RunStatus::Queued, RunStatus::Running),
        (RunStatus::Running, RunStatus::AwaitingApproval),
    ] {
        let before = run_row(CASE, store, ids::RUN_2).await;
        assert_eq!(before.status, from, "{CASE}: the run is driven to {from}");
        for target in RunStatus::ALL.iter().copied() {
            if from.can_move_to(target) {
                continue;
            }
            let refused = store.transition_run(ids::RUN_2, from, target, at).await;
            assert!(
                matches!(refused, Err(StoreError::Constraint(_))),
                "{CASE}: run {from} -> {target} is outside §4.3, got {refused:?}"
            );
        }
        assert_eq!(
            run_row(CASE, store, ids::RUN_2).await,
            before,
            "{CASE}: every refused run pair left the row byte-identical"
        );
        assert!(
            store
                .transition_run(ids::RUN_2, from, to, at)
                .await
                .expect(CASE),
            "{CASE}: {from} -> {to} is the sanctioned step on"
        );
    }

    for (from, to) in [
        (StepStatus::Pending, StepStatus::Running),
        (StepStatus::Running, StepStatus::Done),
        (StepStatus::Done, StepStatus::Superseded),
    ] {
        let before = step_row(CASE, store, ids::RUN_2, ids::STEP_R2_PRD).await;
        assert_eq!(before.status, from, "{CASE}: the step is driven to {from}");
        for target in StepStatus::ALL.iter().copied() {
            if from.can_move_to(target) {
                continue;
            }
            let refused = store
                .transition_step(ids::STEP_R2_PRD, from, target, at)
                .await;
            assert!(
                matches!(refused, Err(StoreError::Constraint(_))),
                "{CASE}: run_step {from} -> {target} is outside §4.3, got {refused:?}"
            );
        }
        assert_eq!(
            step_row(CASE, store, ids::RUN_2, ids::STEP_R2_PRD).await,
            before,
            "{CASE}: every refused step pair left the row byte-identical"
        );
        assert!(
            store
                .transition_step(ids::STEP_R2_PRD, from, to, at)
                .await
                .expect(CASE),
            "{CASE}: {from} -> {to} is the sanctioned step on"
        );
    }

    let item = store
        .transition(ItemId::new(), Status::Open, Status::Closed)
        .await;
    assert!(
        matches!(item, Err(StoreError::NotFound { entity: "item", .. })),
        "{CASE}: plan D14 — an unknown item is NotFound even though the pair is illegal, got \
         {item:?}"
    );
    let run = store
        .transition_run(RunId::new(), RunStatus::Done, RunStatus::Queued, at)
        .await;
    assert!(
        matches!(run, Err(StoreError::NotFound { entity: "run", .. })),
        "{CASE}: and so is an unknown run, got {run:?}"
    );
    let step = store
        .transition_step(StepId::new(), StepStatus::Done, StepStatus::Pending, at)
        .await;
    assert!(
        matches!(
            step,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: and an unknown step, got {step:?}"
    );

    store.fail_run(ids::RUN_2, "boom", at).await.expect(CASE);
    let failed = run_row(CASE, store, ids::RUN_2).await;
    assert_eq!(failed.status, RunStatus::Failed, "{CASE}: the run failed");
    assert_eq!(
        failed.failure.as_deref(),
        Some("boom"),
        "{CASE}: the reason is stored"
    );
    assert_eq!(
        failed.finished_at,
        Some(at),
        "{CASE}: fail_run stamps finished_at from the caller's clock"
    );
    let again = store.fail_run(ids::RUN_2, "again", at).await;
    let StoreError::Constraint(sentence) =
        again.expect_err(&format!("{CASE}: a terminal run cannot fail twice"))
    else {
        panic!("{CASE}: a terminal run is Constraint, not NotFound")
    };
    assert!(
        sentence.contains(RunStatus::Failed.as_str()) && sentence.contains("§4.3"),
        "{CASE}: the refusal is `illegal_move`'s sentence, naming both statuses, got `{sentence}`"
    );
    let missing = store.fail_run(RunId::new(), "boom", at).await;
    assert!(
        matches!(missing, Err(StoreError::NotFound { entity: "run", .. })),
        "{CASE}: an unknown run is NotFound, got {missing:?}"
    );
}

/// The HTUI project's fixture items, which between them hold every [`Status`] and, with their
/// runs, the item states `open`, `blocked`, `failed`, `done` and `closed` without a live run (a
/// test in `fixtures.rs` pins the demo): the two MOD-38 cases sweep the laws over them rather
/// than over a list of their own.
pub(super) fn htui_fixture_items() -> Vec<ItemId> {
    crate::fixtures::demo_data()
        .items
        .into_iter()
        .filter(|item| item.project_id == ids::PROJECT_HTUI)
        .map(|item| item.id)
        .collect()
}

/// MOD-38 plan D4 under MOD-144 (ANA-35 §7.1, PD18): close-out's law is
/// [`Resolution::closes_from`]`(status, finished)`, not the transition table; `finished` is the
/// latest non-cancelled graph run being `done`. Every pair the law refuses is exactly
/// [`resolution_not_closable`]'s sentence, naming the item's [`ItemState`], with nothing written;
/// an `open` item closes as a non-success resolution and reads it back; a `closed` item closes
/// as nothing.
pub(super) async fn close_out_resolution_law<S: WriteStore>(store: &S) {
    const CASE: &str = "close_out_resolution_law";

    let mut swept = Vec::new();
    for item in htui_fixture_items() {
        // A live run is refused before the law is asked (the guard order of `close_out`'s doc),
        // which is `close_out_refuses_a_live_run`'s ground, not this case's.
        if store
            .runs(item)
            .await
            .expect(CASE)
            .iter()
            .any(|run| run.status.is_active())
        {
            continue;
        }
        let before = item_row(CASE, store, item).await;
        let state = state_of(CASE, store, item).await;
        let documents = store.documents(item).await.expect(CASE);
        for resolution in Resolution::ALL.iter().copied() {
            if resolution.closes_from(before.status, state.is_finished()) {
                continue;
            }
            let refused = store
                .close_out(
                    item,
                    resolution,
                    None,
                    new_document(item, "summary", None),
                    &[],
                )
                .await;
            let StoreError::Constraint(sentence) = refused.expect_err(&format!(
                "{CASE}: `{state}` does not close as `{resolution}`"
            )) else {
                panic!("{CASE}: a refused pair is Constraint, not NotFound")
            };
            assert_eq!(
                sentence,
                resolution_not_closable(item, state, resolution),
                "{CASE}: the refusal is the close-out law's sentence"
            );
        }
        assert_eq!(
            item_row(CASE, store, item).await,
            before,
            "{CASE}: every refused pair left the `{state}` row byte-identical"
        );
        assert_eq!(
            store.documents(item).await.expect(CASE),
            documents,
            "{CASE}: and wrote no summary"
        );
        swept.push(state);
    }
    for state in [
        ItemState::Open,
        ItemState::Blocked,
        ItemState::Failed,
        ItemState::Done,
        ItemState::Closed,
    ] {
        assert!(
            swept.contains(&state),
            "{CASE}: the sweep reached a `{state}` item (fixture precondition)"
        );
    }

    let open = item_row(CASE, store, ids::HTUI_ANA_2).await;
    assert_eq!(open.status, Status::Open, "{CASE}: fixture precondition");
    let refused = store
        .close_out(
            ids::HTUI_ANA_2,
            Resolution::Done,
            None,
            new_document(ids::HTUI_ANA_2, "summary", None),
            &[],
        )
        .await;
    assert!(
        matches!(&refused, Err(StoreError::Constraint(sentence))
            if *sentence == resolution_not_closable(ids::HTUI_ANA_2, ItemState::Open, Resolution::Done)),
        "{CASE}: an open item does not close as done, got {refused:?}"
    );
    let written = store
        .close_out(
            ids::HTUI_ANA_2,
            Resolution::Withdrawn,
            None,
            new_document(ids::HTUI_ANA_2, "summary", None),
            &[],
        )
        .await
        .expect(CASE);
    assert_eq!(written.version, 1, "{CASE}: the first summary of the item");
    let closed = item_row(CASE, store, ids::HTUI_ANA_2).await;
    assert_eq!(
        (closed.status, closed.resolution),
        (Status::Closed, Some(Resolution::Withdrawn)),
        "{CASE}: an open item closes as withdrawn, and says so"
    );
    assert!(
        closed.closed_at.is_some(),
        "{CASE}: close-out stamps closed_at"
    );

    for item in [ids::HTUI_FIX_1, ids::HTUI_ANA_2] {
        let before = item_row(CASE, store, item).await;
        for resolution in Resolution::ALL.iter().copied() {
            let refused = store
                .close_out(
                    item,
                    resolution,
                    None,
                    new_document(item, "summary", None),
                    &[],
                )
                .await;
            assert!(
                matches!(&refused, Err(StoreError::Constraint(sentence))
                    if *sentence == resolution_not_closable(item, ItemState::Closed, resolution)),
                "{CASE}: a closed item does not close again as `{resolution}`, got {refused:?}"
            );
        }
        assert_eq!(
            item_row(CASE, store, item).await,
            before,
            "{CASE}: a second close-out keeps the first resolution"
        );
    }
}

/// MOD-38 PRD D1: `transition` never reaches `closed`, from any status; close-out is the only way
/// in. The refusal is [`illegal_move`]'s sentence with the row untouched, and plan D14's
/// precedence still holds: an unknown id is `NotFound` first.
pub(super) async fn transition_never_reaches_closed<S: WriteStore>(store: &S) {
    const CASE: &str = "transition_never_reaches_closed";

    for item in htui_fixture_items() {
        let before = item_row(CASE, store, item).await;
        let refused = store.transition(item, before.status, Status::Closed).await;
        let StoreError::Constraint(sentence) = refused.expect_err(&format!(
            "{CASE}: `{}` does not transition into `closed`",
            before.status
        )) else {
            panic!("{CASE}: an illegal move is Constraint, not NotFound")
        };
        assert_eq!(
            sentence,
            illegal_move("item", before.status, Status::Closed),
            "{CASE}: the refusal is `illegal_move`'s sentence"
        );
        assert_eq!(
            item_row(CASE, store, item).await,
            before,
            "{CASE}: the refused `{}` row is byte-identical",
            before.status
        );
    }

    let unknown = store
        .transition(ItemId::new(), Status::Open, Status::Closed)
        .await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "item", .. })),
        "{CASE}: plan D14 — an unknown item is NotFound even though the pair is illegal, got \
         {unknown:?}"
    );
}
