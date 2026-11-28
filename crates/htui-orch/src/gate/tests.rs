//! Tests of `gate`.
#![cfg(test)]

use chrono::TimeDelta;
use htui_agent::conformance::epoch;
use htui_agent::error::DriverError;
use htui_agent::event::{DoneEvent, StopReason};
use htui_agent::record::CapBreach;
use htui_core::fixtures::{demo_data, ids};
use htui_core::model::{Document, GraphSnapshot, StepRole, VerifyOutcome};

use htui_core::model::{
    BatchId, DocumentId, GateOutcome, NewDocument, NewRepo, NewRunStep, RepoId, Run, RunStep,
    RunStepCommit, StepStatus,
};
use htui_core::store::{MemStore, ReadStore as _, StepFence, WriteStore as _};

use super::{
    GateContext, LoopOutcome, LoopStop, Settle, SettleInput, StepFailure, Verdict, edge_loop,
    loop_failure, no_progress, parse_verdict, retire_slot, settle,
};
use crate::isolate::SystemClock;
use crate::status::RunFailure;

/// A `review` document body, since `settle` reads the front matter off one.
fn document(body: &str) -> Document {
    let mut document = demo_data()
        .documents
        .into_iter()
        .next()
        .expect("the fixture seeds documents");
    document.body = body.to_owned();
    document
}

/// A settle input that settles `ok`, which every case below then spoils in exactly one way.
fn ok_input<'a>(
    driver: &'a Result<DoneEvent, DriverError>,
    output: Option<&'a Document>,
) -> SettleInput<'a> {
    SettleInput {
        driver,
        cap_breach: None,
        cap_batch: None,
        started_at: epoch(),
        now: epoch(),
        deadline_seconds: Some(7200),
        deadline_cut: false,
        output,
        verify_outcome: None,
        reads_verdict: false,
        unmerged: None,
    }
}

fn done(stop: StopReason) -> Result<DoneEvent, DriverError> {
    Ok(DoneEvent { stop_reason: stop })
}

/// ANA-5 `:1327-1331`'s grammar, arm by arm, plus the two shapes that are *almost* it.
#[test]
fn the_verdict_parser_reads_ana5s_three_lines() {
    assert_eq!(
        parse_verdict("---\nverdict: approve\n---\nlooks good"),
        Verdict::Approve
    );
    assert_eq!(
        parse_verdict("---\nverdict: request-changes\n---\nno tests"),
        Verdict::RequestChanges
    );
    assert_eq!(
        parse_verdict("---\r\nverdict: approve\r\n---\r\nbody"),
        Verdict::Approve,
        "a review written on Windows is the same review"
    );
    assert_eq!(
        parse_verdict("---\nVERDICT: Approve\n---\n"),
        Verdict::Approve,
        "the key is matched case-insensitively and the value lowercased"
    );
    assert_eq!(
        parse_verdict("---\nverdict:   request-changes  \n---\n"),
        Verdict::RequestChanges,
        "the value is trimmed"
    );
}

/// Plan D10: only the exact value rejects, and the two "nearly" shapes are `Absent`, not
/// rejections. ANA-5 `:1334-1336` says the opposite and D10 overrides it; this is that test.
#[test]
fn only_an_exact_request_changes_is_a_rejection() {
    for body in [
        "",
        "no front matter at all",
        "--- \nverdict: request-changes\n---\n", // trailing space on the fence
        "---\nverdict: request-changes\n--\n",   // a two-dash closing fence
        "---\nsummary: request-changes\n---\n",  // the wrong key
        "---\nrequest-changes\n---\n",           // no key at all
        "---\nverdict: approve\n",               // no closing fence
    ] {
        assert_eq!(
            parse_verdict(body),
            Verdict::Absent,
            "`{body:?}` is not a rejection (plan D10)"
        );
    }
    assert_eq!(
        parse_verdict("---\nverdict: Block\n---\n"),
        Verdict::Other("Block".to_owned()),
        "an unrecognised value is carried verbatim for the `gate_note`"
    );
}

/// ANA-2 `:436-441`'s table, one assertion per row, on a driver result that would otherwise
/// settle `ok`.
#[test]
fn settle_reads_ana2s_three_values() {
    let output = document("body");

    let ended = done(StopReason::EndTurn);
    assert_eq!(
        settle(&ok_input(&ended, Some(&output))),
        Settle::Ok { note: None }
    );

    for stop in [
        StopReason::Refusal,
        StopReason::MaxTokens,
        StopReason::MaxTurnRequests,
    ] {
        let result = done(stop);
        assert_eq!(
            settle(&ok_input(&result, Some(&output))),
            Settle::Failed(StepFailure::Stopped(stop)),
            "`{stop}` settles failed"
        );
    }

    let cancelled = done(StopReason::Cancelled);
    assert_eq!(
        settle(&ok_input(&cancelled, Some(&output))),
        Settle::Ok { note: None },
        "`cancelled` is a status, not a settle outcome (`docs/ANA-2.md:441`)"
    );

    let closed: Result<DoneEvent, DriverError> = Err(DriverError::Closed);
    assert!(matches!(
        settle(&ok_input(&closed, Some(&output))),
        Settle::Failed(StepFailure::Driver(_))
    ));

    assert_eq!(
        settle(&ok_input(&ended, None)),
        Settle::Failed(StepFailure::MissingOutput),
        "`docs/ANA-2.md:430`"
    );
}

/// Plan D2's whole content: `NULL` is the normal case and must settle `ok`, because every
/// seeded phase has `verify_command: None` and §4.2's literal `IN ('pass','unavailable')`
/// would make validation criterion 1 unreachable.
#[test]
fn a_null_verify_outcome_settles_ok() {
    let output = document("body");
    let ended = done(StopReason::EndTurn);

    for outcome in [
        None,
        Some(VerifyOutcome::Pass),
        Some(VerifyOutcome::Unavailable),
    ] {
        let input = SettleInput {
            verify_outcome: outcome,
            ..ok_input(&ended, Some(&output))
        };
        assert_eq!(
            settle(&input),
            Settle::Ok { note: None },
            "{outcome:?} is not a failure (plan D2)"
        );
    }

    let failed = SettleInput {
        verify_outcome: Some(VerifyOutcome::Fail),
        ..ok_input(&ended, Some(&output))
    };
    assert_eq!(settle(&failed), Settle::Failed(StepFailure::VerifyFailed));
}

/// MOD-139 M3 D6: the post-check sits after `MissingOutput` and before `VerifyFailed`:
/// driver error > stop > cap > deadline > `MissingOutput` > `IntegrateIncomplete` >
/// `VerifyFailed`.
#[test]
fn integrate_incomplete_outranks_verify_not_missing_output() {
    let output = document("body");
    let ended = done(StopReason::EndTurn);
    let parts = vec!["ui".to_owned()];
    let unmerged = Some(super::Unmerged {
        node: "implement",
        parts: &parts,
    });
    let incomplete = Settle::Failed(StepFailure::IntegrateIncomplete {
        node: "implement".to_owned(),
        parts: parts.clone(),
    });

    let alone = SettleInput {
        unmerged,
        ..ok_input(&ended, Some(&output))
    };
    assert_eq!(settle(&alone), incomplete);

    let verify_failed = SettleInput {
        unmerged,
        verify_outcome: Some(VerifyOutcome::Fail),
        ..ok_input(&ended, Some(&output))
    };
    assert_eq!(
        settle(&verify_failed),
        incomplete,
        "the post-check outranks verify"
    );

    let no_output = SettleInput {
        unmerged,
        ..ok_input(&ended, None)
    };
    assert_eq!(
        settle(&no_output),
        Settle::Failed(StepFailure::MissingOutput),
        "a missing document outranks the post-check"
    );

    let late = SettleInput {
        unmerged,
        deadline_seconds: Some(1),
        now: epoch() + TimeDelta::seconds(2),
        ..ok_input(&ended, Some(&output))
    };
    assert_eq!(
        settle(&late),
        Settle::Failed(StepFailure::DeadlineElapsed),
        "the deadline outranks the post-check"
    );

    let closed: Result<DoneEvent, DriverError> = Err(DriverError::Closed);
    let crashed = SettleInput {
        unmerged,
        ..ok_input(&closed, Some(&output))
    };
    assert!(
        matches!(settle(&crashed), Settle::Failed(StepFailure::Driver(_))),
        "the driver's own error outranks the post-check"
    );
}

/// MOD-139 M3 D6: a post-check that found nothing settles as if it never ran.
#[test]
fn an_empty_unmerged_list_settles_ok() {
    let output = document("body");
    let ended = done(StopReason::EndTurn);
    let input = SettleInput {
        unmerged: Some(super::Unmerged {
            node: "implement",
            parts: &[],
        }),
        ..ok_input(&ended, Some(&output))
    };
    assert_eq!(settle(&input), Settle::Ok { note: None });
}

/// MOD-139 M3 Confirm 3 (blueprint P-1): only the step's own `integrate_incomplete` settle
/// note, of its own attempt, reads as that park.
#[tokio::test]
async fn parked_unmerged_reads_the_steps_own_note() {
    let store = MemStore::demo();
    let step = step_at(&store, 30, "implement", 1, 0, &[]).await;
    let other = step_at(&store, 31, "review", 1, 0, &[]).await;
    let note = |body: &str, via: Option<htui_core::model::StepId>| htui_core::model::Note {
        id: htui_core::model::NoteId::new(),
        item_id: ids::HTUI_ANA_1,
        body: body.to_owned(),
        created_by: ids::USER,
        box_id: None,
        via_step_id: via,
        created_at: epoch(),
    };
    let own = "step `implement` attempt 1: integrate_incomplete: part `ui` of `implement` is \
                   not merged";
    assert!(super::parked_unmerged(&[note(own, Some(step.id))], &step));
    assert!(
        !super::parked_unmerged(&[note(own, Some(other.id))], &step),
        "another step's note"
    );
    assert!(
        !super::parked_unmerged(
            &[note(
                "step `implement` attempt 2: integrate_incomplete: part `ui` of `implement` \
                     is not merged",
                Some(step.id)
            )],
            &step
        ),
        "another attempt's note"
    );
    assert!(
        !super::parked_unmerged(
            &[note(
                "step `implement` attempt 1: verify_outcome: fail",
                Some(step.id)
            )],
            &step
        ),
        "a note that is not the post-check's"
    );
    assert!(!super::parked_unmerged(&[], &step));
}

/// Plan D8's step deadline, evaluated against the clock and never against a sleep.
#[test]
fn a_step_that_outlives_its_deadline_settles_failed() {
    let output = document("body");
    let ended = done(StopReason::EndTurn);

    let late = SettleInput {
        deadline_seconds: Some(1),
        now: epoch() + TimeDelta::seconds(2),
        ..ok_input(&ended, Some(&output))
    };
    assert_eq!(
        settle(&late),
        Settle::Failed(StepFailure::DeadlineElapsed),
        "`docs/ANA-2.md:439`"
    );

    let exact = SettleInput {
        deadline_seconds: Some(1),
        now: epoch() + TimeDelta::seconds(1),
        ..ok_input(&ended, Some(&output))
    };
    assert_eq!(
        settle(&exact),
        Settle::Ok { note: None },
        "the deadline is exclusive: elapsed means past, not at"
    );

    let none = SettleInput {
        deadline_seconds: None,
        now: epoch() + TimeDelta::days(400),
        ..ok_input(&ended, Some(&output))
    };
    assert_eq!(settle(&none), Settle::Ok { note: None });
}

/// `R-AGT-7`'s cap outranks the document but not the driver: a session the recorder cancelled
/// wrote no artefact either, and reporting it as `missing_output` would hide the reason.
#[test]
fn a_cap_breach_settles_failed_before_the_document_is_looked_at() {
    let ended = done(StopReason::EndTurn);
    let breached = SettleInput {
        cap_breach: Some(CapBreach {
            cap_micros: 1_000,
            spent_micros: 2_000,
            at: epoch(),
        }),
        ..ok_input(&ended, None)
    };
    assert_eq!(
        settle(&breached),
        Settle::Failed(StepFailure::CapBreached { batch: None })
    );
}

/// MOD-12 M2 D6: a breach whose binding term was the batch's remainder settles `CapBreached`
/// naming the batch. That sentence lands in the item note `note_step` writes
/// (``step `<phase>` attempt N: cap breached (batch <id>)``), and in `run.failure` when the
/// failure ends the run; `run_step.gate_note` is not written on a failed settle.
#[test]
fn a_batch_bound_breach_names_the_batch() {
    let ended = done(StopReason::EndTurn);
    let batch = BatchId::new();
    let breached = SettleInput {
        cap_breach: Some(CapBreach {
            cap_micros: 400,
            spent_micros: 600,
            at: epoch(),
        }),
        cap_batch: Some(batch),
        ..ok_input(&ended, None)
    };
    let failure = StepFailure::CapBreached { batch: Some(batch) };
    assert_eq!(settle(&breached), Settle::Failed(failure.clone()));
    assert_eq!(failure.to_string(), format!("cap breached (batch {batch})"));
    assert_eq!(
        failure.run_failure_text(),
        format!("cap breached (batch {batch})")
    );

    let output = document("body");
    let unbreached = SettleInput {
        cap_batch: Some(batch),
        ..ok_input(&ended, Some(&output))
    };
    assert_eq!(
        settle(&unbreached),
        Settle::Ok { note: None },
        "the batch is read only with a breach"
    );
}

/// MOD-37 M4 D1: a session the step deadline's timer cut settles `DeadlineElapsed` with the
/// engine clock still inside the deadline (the two clocks need not agree), and the rule keeps
/// its rank: below the driver's own error and the cap breach.
#[test]
fn a_cut_session_settles_deadline_elapsed_whatever_the_clock_says() {
    let output = document("body");
    let cancelled = done(StopReason::Cancelled);
    let cut = SettleInput {
        deadline_cut: true,
        ..ok_input(&cancelled, Some(&output))
    };
    assert_eq!(cut.now, cut.started_at, "the engine clock has not moved");
    assert_eq!(settle(&cut), Settle::Failed(StepFailure::DeadlineElapsed));

    let breached = SettleInput {
        cap_breach: Some(CapBreach {
            cap_micros: 1_000,
            spent_micros: 2_000,
            at: epoch(),
        }),
        deadline_cut: true,
        ..ok_input(&cancelled, Some(&output))
    };
    assert_eq!(
        settle(&breached),
        Settle::Failed(StepFailure::CapBreached { batch: None }),
        "the cap breach outranks the cut"
    );

    let closed: Result<DoneEvent, DriverError> = Err(DriverError::Closed);
    let failed = SettleInput {
        deadline_cut: true,
        ..ok_input(&closed, Some(&output))
    };
    assert!(
        matches!(settle(&failed), Settle::Failed(StepFailure::Driver(_))),
        "the driver's own error outranks the cut"
    );

    let uncut = SettleInput {
        deadline_cut: false,
        ..ok_input(&cancelled, Some(&output))
    };
    assert_eq!(settle(&uncut), Settle::Ok { note: None });
}

/// The front matter is read only for a `review` phase, and only `request-changes` rejects.
#[test]
fn a_review_verdict_decides_rejected_and_nothing_else_does() {
    let ended = done(StopReason::EndTurn);

    let rejecting = document("---\nverdict: request-changes\n---\nno tests");
    let input = SettleInput {
        reads_verdict: true,
        ..ok_input(&ended, Some(&rejecting))
    };
    assert_eq!(
        settle(&input),
        Settle::Rejected {
            verdict_line: "verdict: request-changes".to_owned()
        }
    );

    let same_body_not_a_review = ok_input(&ended, Some(&rejecting));
    assert_eq!(
        settle(&same_body_not_a_review),
        Settle::Ok { note: None },
        "a non-review phase never reads front matter"
    );

    let odd = document("---\nverdict: Block\n---\nhmm");
    let input = SettleInput {
        reads_verdict: true,
        ..ok_input(&ended, Some(&odd))
    };
    assert_eq!(
        settle(&input),
        Settle::Ok {
            note: Some("verdict: Block (unrecognised)".to_owned())
        },
        "plan D10: recorded, not rejected"
    );

    let silent = document("no front matter");
    let input = SettleInput {
        reads_verdict: true,
        ..ok_input(&ended, Some(&silent))
    };
    assert_eq!(
        settle(&input),
        Settle::Ok { note: None },
        "silence is not a rejection (plan D10)"
    );
}

/// The step's `gate_note` vocabulary, which the blueprint fixes verbatim (§5.4).
#[test]
fn step_failure_display_is_the_gate_notes_vocabulary() {
    assert_eq!(
        StepFailure::Stopped(StopReason::Refusal).to_string(),
        "stop_reason: refusal"
    );
    assert_eq!(
        StepFailure::CapBreached { batch: None }.to_string(),
        "cap breached"
    );
    assert_eq!(StepFailure::DeadlineElapsed.to_string(), "deadline elapsed");
    assert_eq!(StepFailure::MissingOutput.to_string(), "missing_output");
    assert_eq!(
        StepFailure::Driver("boom".to_owned()).to_string(),
        "driver: boom"
    );

    // Only `missing_output` has a `run.failure` word (plan D12); the rest fall back to their
    // own sentence, because `finish_run` refuses a `failed` move with no text (A-3).
    assert_eq!(
        StepFailure::MissingOutput.run_failure_text(),
        "missing_output"
    );
    assert!(
        StepFailure::CapBreached { batch: None }
            .run_failure()
            .is_none()
    );
    assert_eq!(
        StepFailure::CapBreached { batch: None }.run_failure_text(),
        "cap breached"
    );

    // MOD-139 M3 D6: the post-check's note and its `run.failure` are one sentence.
    let incomplete = StepFailure::IntegrateIncomplete {
        node: "implement".to_owned(),
        parts: vec!["ui".to_owned()],
    };
    assert_eq!(
        incomplete.to_string(),
        "integrate_incomplete: part `ui` of `implement` is not merged"
    );
    assert_eq!(
        incomplete.run_failure_text(),
        "integrate_incomplete: part `ui` of `implement` is not merged"
    );
    assert_eq!(
        incomplete.run_failure(),
        Some(RunFailure::IntegrateIncomplete {
            node: "implement".to_owned(),
            parts: vec!["ui".to_owned()],
        })
    );
}

/// A loop edge `from → to` of `kind`, with `loop_limit`.
fn loop_edge(
    from: &str,
    to: &str,
    kind: htui_core::model::EdgeKind,
    loop_limit: Option<i32>,
) -> htui_core::model::SnapshotEdge {
    htui_core::model::SnapshotEdge {
        from: from.to_owned(),
        to: to.to_owned(),
        kind,
        predicate: None,
        loop_limit,
    }
}

/// MOD-138 M2 D7: a `changes_requested` loop's escalation keeps the review loop's bytes; a
/// `fails` or `asks_you` loop's names its kind and both ends.
#[test]
fn loop_failure_is_review_for_changes_requested() {
    use htui_core::model::EdgeKind;
    assert_eq!(
        loop_failure(
            &loop_edge("audit", "implement", EdgeKind::ChangesRequested, Some(1)),
            2
        ),
        RunFailure::ReviewLoopExhausted(2)
    );
    assert_eq!(
        loop_failure(&loop_edge("test", "implement", EdgeKind::Fails, Some(1)), 2),
        RunFailure::LoopExhausted {
            kind: EdgeKind::Fails,
            from: "test".to_owned(),
            to: "implement".to_owned(),
            attempts: 2,
        }
    );
    assert_eq!(
        loop_failure(&loop_edge("review", "plan", EdgeKind::AsksYou, None), 1),
        RunFailure::LoopExhausted {
            kind: EdgeKind::AsksYou,
            from: "review".to_owned(),
            to: "plan".to_owned(),
            attempts: 1,
        }
    );
}

/// MOD-138 M2 D7 on a diamond `a → {b, c} → d` with `d → b` `changes_requested`: the region is
/// every node on a forward path from `b` to `d`, so `b` is superseded and the rejecting `d`
/// cancelled, while `a` and the side branch `c` keep their `done` rows. The nodes sit at
/// positions 10 to 13 so `RUN_3`'s own rows (position 0) are never in the way.
#[tokio::test]
async fn edge_loop_retires_only_rows_in_the_region() {
    use htui_core::model::EdgeKind;
    let store = MemStore::demo();
    let (run, mut snapshot) = run_3();
    let template = snapshot.phases[0].clone();
    snapshot.v = GraphSnapshot::V;
    snapshot.phases = [("a", 10), ("b", 11), ("c", 12), ("d", 13)]
        .into_iter()
        .map(|(name, position)| {
            let mut phase = template.clone();
            phase.name = name.to_owned();
            phase.output_kind = name.to_owned();
            phase.position = position;
            phase.fan_out = 1;
            phase.retry_limit = 1;
            phase
        })
        .collect();
    let next = |from: &str, to: &str| loop_edge(from, to, EdgeKind::Next, None);
    let back = loop_edge("d", "b", EdgeKind::ChangesRequested, Some(1));
    snapshot.edges = vec![
        next("a", "b"),
        next("a", "c"),
        next("b", "d"),
        next("c", "d"),
        back.clone(),
    ];
    let ctx = GateContext {
        store: &store,
        clock: &SystemClock,
        run: &run,
        snapshot: &snapshot,
        user: ids::USER,
        box_id: ids::BOX,
        fence: StepFence::Unleased,
        walk: None,
        end: None::<&super::NoEnd>,
    };
    let done = [StepStatus::Running, StepStatus::Done];
    let a = step_at(&store, 10, "a", 1, 0, &done).await;
    let b = step_at(&store, 11, "b", 1, 0, &done).await;
    let c = step_at(&store, 12, "c", 1, 0, &done).await;
    let d = step_at(
        &store,
        13,
        "d",
        1,
        0,
        &[StepStatus::Running, StepStatus::Failed],
    )
    .await;

    let outcome = edge_loop(&ctx, &d, &back)
        .await
        .expect("the loop reads rows and retires them");
    assert_eq!(
        outcome,
        LoopOutcome::Resumed {
            position: 11,
            attempt: 2
        }
    );
    assert_eq!(status_of(&store, b.id).await, StepStatus::Superseded);
    assert_eq!(status_of(&store, d.id).await, StepStatus::Cancelled);
    assert_eq!(
        status_of(&store, a.id).await,
        StepStatus::Done,
        "upstream of the target"
    );
    assert_eq!(
        status_of(&store, c.id).await,
        StepStatus::Done,
        "`c` is on no path from `b` to `d`: rows win (ANA-33 §7.3)"
    );
}

/// Blueprint A5: a back `asks_you` loop is bounded by its budget alone, because a human
/// approves every turn. The same rows that stop a `changes_requested` loop on
/// `no_progress_review` let an `asks_you` loop over the same ends retire and resume.
#[tokio::test]
async fn an_asks_you_loop_skips_the_no_progress_test() {
    use htui_core::model::EdgeKind;
    let store = MemStore::demo();
    let (run, snapshot) = run_3();
    let ctx = GateContext {
        store: &store,
        clock: &SystemClock,
        run: &run,
        snapshot: &snapshot,
        user: ids::USER,
        box_id: ids::BOX,
        fence: StepFence::Unleased,
        walk: None,
        end: None::<&super::NoEnd>,
    };
    let implement = step_at(
        &store,
        2,
        "implement",
        2,
        0,
        &[StepStatus::Running, StepStatus::Done],
    )
    .await;
    let first = review_at(&store, 1, GateOutcome::Rejected).await;
    let second = review_at(&store, 2, GateOutcome::Rejected).await;
    for by in [&first, &second] {
        produce(
            &store,
            "review",
            Some(by),
            "---\nverdict: request-changes\n---\nno tests\n",
        )
        .await;
    }
    let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
    assert_eq!(
        no_progress(&ctx, &steps, 2, 3, 2).await.expect("reads"),
        Some(LoopStop::NoProgressReview),
        "the control: these rows stop a review loop"
    );

    let asks = loop_edge("review", "implement", EdgeKind::AsksYou, Some(5));
    let second = steps
        .iter()
        .find(|row| row.id == second.id)
        .expect("the review row");
    let outcome = edge_loop(&ctx, second, &asks)
        .await
        .expect("the loop reads rows and retires them");
    assert_eq!(
        outcome,
        LoopOutcome::Resumed {
            position: 2,
            attempt: 3
        }
    );
    assert_eq!(
        status_of(&store, implement.id).await,
        StepStatus::Superseded
    );
}

/// Blueprint A4, both of `edge_loop`'s `NoTarget` sites, on the `running` `RUN_4` (`RUN_3` is
/// `done`, so its `finish_run` would be refused): a target that has **no row** (`plan` never
/// ran) and a key the snapshot does not name (`audit`). Either way the run fails
/// `no_loop_target` and no row is retired.
#[tokio::test]
async fn edge_loop_to_a_rowless_target_is_no_target() {
    use htui_core::model::{EdgeKind, RunStatus};
    for (to, why) in [
        ("plan", "a target with no row never ran"),
        ("audit", "a key the snapshot does not name"),
    ] {
        let store = MemStore::demo();
        let run = store
            .run(ids::RUN_4)
            .await
            .expect("MemStore never fails a read")
            .expect("RUN_4 exists");
        assert_eq!(run.status, RunStatus::Running, "the fixture's live run");
        let snapshot: GraphSnapshot =
            serde_json::from_value(run.graph_snapshot.clone().expect("a graph run"))
                .expect("the fixture snapshot is a `GraphSnapshot`");
        assert!(
            snapshot.phases.iter().any(|phase| phase.name == "plan"),
            "the FEAT graph has a `plan` phase"
        );
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: None,
            end: None::<&super::NoEnd>,
        };
        let prd = step_of(
            &store,
            ids::RUN_4,
            (0, 1, 0),
            "prd",
            &[StepStatus::Running, StepStatus::Done],
        )
        .await;
        let review = step_of(
            &store,
            ids::RUN_4,
            (3, 1, 0),
            "review",
            &[StepStatus::Running, StepStatus::Failed],
        )
        .await;

        let edge = loop_edge("review", to, EdgeKind::ChangesRequested, Some(2));
        let outcome = edge_loop(&ctx, &review, &edge)
            .await
            .expect("the loop reads rows and fails the run");
        assert_eq!(outcome, LoopOutcome::NoTarget, "{why}");

        let row = store
            .run(ids::RUN_4)
            .await
            .expect("MemStore never fails a read")
            .expect("RUN_4 exists");
        assert_eq!(row.status, RunStatus::Failed, "{why}");
        assert_eq!(row.failure.as_deref(), Some("no_loop_target"), "{why}");
        let steps = store.run_steps(ids::RUN_4).await.expect("RUN_4 exists");
        let status = |id| {
            steps
                .iter()
                .find(|step| step.id == id)
                .expect("the row exists")
                .status
        };
        assert_eq!(status(prd.id), StepStatus::Done, "{why}: nothing retired");
        assert_eq!(
            status(review.id),
            StepStatus::Failed,
            "{why}: nothing retired"
        );
        assert_eq!(steps.len(), 2, "{why}: no successor row");
    }
}

/// `RUN_4` (the fixture's `running` FEAT run) and its snapshot, made v2 with `edges` in place
/// of its lift: the gate's park needs a `running` run, which `RUN_3` is not.
async fn run_4_with(
    store: &MemStore,
    edges: Vec<htui_core::model::SnapshotEdge>,
) -> (Run, GraphSnapshot) {
    let run = store
        .run(ids::RUN_4)
        .await
        .expect("MemStore never fails a read")
        .expect("RUN_4 exists");
    let mut snapshot: GraphSnapshot =
        serde_json::from_value(run.graph_snapshot.clone().expect("a graph run"))
            .expect("the fixture snapshot is a `GraphSnapshot`");
    snapshot.v = GraphSnapshot::V;
    snapshot.edges = edges;
    (run, snapshot)
}

/// FEAT's chain `prd → plan → implement → review` over `next`, with `swap` in place of the
/// `prd → plan` link when it is `Some`, and `extra` after.
fn feat_edges(
    swap: Option<htui_core::model::SnapshotEdge>,
    extra: &[htui_core::model::SnapshotEdge],
) -> Vec<htui_core::model::SnapshotEdge> {
    use htui_core::model::EdgeKind;
    let mut edges = vec![
        swap.unwrap_or_else(|| loop_edge("prd", "plan", EdgeKind::Next, None)),
        loop_edge("plan", "implement", EdgeKind::Next, None),
        loop_edge("implement", "review", EdgeKind::Next, None),
    ];
    edges.extend_from_slice(extra);
    edges
}

/// The bodies of `RUN_4`'s item's notes.
async fn notes_of_run_4(store: &MemStore, run: &Run) -> Vec<String> {
    store
        .notes(run.item_id.expect("a graph run has an item"))
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .map(|note| note.body)
        .collect()
}

/// MOD-138 M2 D8 (plan Q-B): a node with an outgoing `asks_you` edge parks an `ok` settle
/// whatever its own gate says, `never` and `on_failure` included, and writes the stop note
/// naming what approve takes and what reject declines. Auto mode's downgrade is a
/// `gate_effective` of `never`, so this is also why auto mode never skips the stop.
#[tokio::test]
async fn an_asks_you_node_parks_an_ok_settle_whatever_its_gate() {
    use crate::command::Rest;
    use htui_core::model::{EdgeKind, Gate, RunStatus};
    for gate in [Gate::Always, Gate::OnFailure, Gate::Never] {
        let store = MemStore::demo();
        let asks = loop_edge("prd", "plan", EdgeKind::AsksYou, None);
        let (run, snapshot) = run_4_with(&store, feat_edges(Some(asks), &[])).await;
        let mut phase = snapshot
            .phases
            .iter()
            .find(|phase| phase.name == "prd")
            .expect("the FEAT graph has a `prd` phase")
            .clone();
        phase.gate_effective = gate;
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: None,
            end: None::<&super::NoEnd>,
        };
        let prd = step_of(&store, ids::RUN_4, (0, 1, 0), "prd", &[StepStatus::Running]).await;

        let landing = super::apply(
            &ctx,
            &prd,
            &phase,
            Settle::Ok {
                note: Some("fine".to_owned()),
            },
        )
        .await
        .expect("the park is written");
        assert_eq!(
            landing,
            super::Landing::Rest(Rest {
                run: RunStatus::AwaitingApproval,
                position: Some(0),
                failure: None,
            }),
            "{gate:?}"
        );
        let steps = store.run_steps(ids::RUN_4).await.expect("RUN_4 exists");
        let row = steps
            .iter()
            .find(|row| row.id == prd.id)
            .expect("the row exists");
        assert_eq!(row.status, StepStatus::AwaitingApproval, "{gate:?}");
        let parked = store
            .run(ids::RUN_4)
            .await
            .expect("MemStore never fails a read")
            .expect("RUN_4 exists");
        assert_eq!(parked.status, RunStatus::AwaitingApproval, "{gate:?}");
        let notes = notes_of_run_4(&store, &run).await;
        assert!(
            notes
                .iter()
                .any(|body| body == "step `prd` attempt 1: fine"),
            "{gate:?}: the settle's own note: {notes:?}"
        );
        assert!(
            notes.iter().any(|body| body
                == "step `prd` attempt 1 waits on you: approve takes `plan`; reject or \
                        accept artifact declines it, and the step's work lands either way; \
                        retry redoes the step"),
            "{gate:?}: the stop note: {notes:?}"
        );
    }
}

/// MOD-138 M2 D7, blueprint A9: once a back `asks_you` edge's budget is spent, the source
/// still stops at its gate, now as the escalation: the `LoopExhausted` note and failure, the
/// run `awaiting_approval`, and the item **not** blocked, because the stop is the checkpoint
/// and `answer_gate` has no item guard.
#[tokio::test]
async fn a_spent_back_asks_you_stop_writes_the_escalation_without_blocking() {
    use crate::command::Rest;
    use htui_core::model::{EdgeKind, Gate, RunStatus};
    let store = MemStore::demo();
    let back = loop_edge("review", "plan", EdgeKind::AsksYou, Some(1));
    let (run, snapshot) = run_4_with(&store, feat_edges(None, &[back])).await;
    let mut phase = snapshot
        .phases
        .iter()
        .find(|phase| phase.name == "review")
        .expect("the FEAT graph has a `review` phase")
        .clone();
    phase.gate_effective = Gate::Never;
    let ctx = GateContext {
        store: &store,
        clock: &SystemClock,
        run: &run,
        snapshot: &snapshot,
        user: ids::USER,
        box_id: ids::BOX,
        fence: StepFence::Unleased,
        walk: None,
        end: None::<&super::NoEnd>,
    };
    let item = run.item_id.expect("a graph run has an item");
    let before = store
        .item(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the item exists")
        .status;
    // `plan` ran twice already: `may_attempt(3, 1)` is spent.
    step_of(
        &store,
        ids::RUN_4,
        (1, 2, 0),
        "plan",
        &[StepStatus::Running, StepStatus::Done],
    )
    .await;
    let review = step_of(
        &store,
        ids::RUN_4,
        (3, 2, 0),
        "review",
        &[StepStatus::Running],
    )
    .await;

    let landing = super::apply(&ctx, &review, &phase, Settle::Ok { note: None })
        .await
        .expect("the park and the notes are written");
    assert_eq!(
        landing,
        super::Landing::Rest(Rest {
            run: RunStatus::AwaitingApproval,
            position: Some(3),
            failure: Some(RunFailure::LoopExhausted {
                kind: EdgeKind::AsksYou,
                from: "review".to_owned(),
                to: "plan".to_owned(),
                attempts: 2,
            }),
        })
    );
    let parked = store
        .run(ids::RUN_4)
        .await
        .expect("MemStore never fails a read")
        .expect("RUN_4 exists");
    assert_eq!(parked.status, RunStatus::AwaitingApproval);
    let after = store
        .item(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the item exists")
        .status;
    assert_eq!(after, before, "A9: the item is not moved");
    assert_ne!(after, htui_core::model::Status::Blocked);
    let notes = notes_of_run_4(&store, &run).await;
    assert!(
        notes.iter().any(|body| body
            == "asks_you loop exhausted after 2 attempts: `review` to `plan`: phase `plan`, \
                    attempt 2, stop reason `exhausted`"),
        "{notes:?}"
    );
    assert!(
        notes.iter().any(|body| body
            == "step `review` attempt 2 waits on you: approve walks on (the loop back to \
                    `plan` is spent); reject or accept artifact declines it, and the step's work \
                    lands either way; retry redoes the step"),
        "the spent loop is not offered as approve's target: {notes:?}"
    );
}

/// MOD-138 M2 D7, blueprint A4 (T5 repair 2): a back `asks_you` edge whose target has no
/// row (an `if` decision skipped it, or it never ran) is neither open nor spent. The walk
/// owes no `Loop` over it and `edge_loop` reads it as `NoTarget`, so the stop is no
/// escalation: no `LoopExhausted` failure or note, and the stop note says the target never
/// ran instead of calling its loop spent.
#[tokio::test]
async fn a_back_asks_you_stop_over_a_target_that_never_ran_does_not_escalate() {
    use crate::command::Rest;
    use htui_core::model::{EdgeKind, Gate, RunStatus};
    let store = MemStore::demo();
    let back = loop_edge("review", "plan", EdgeKind::AsksYou, Some(3));
    let (run, snapshot) = run_4_with(&store, feat_edges(None, &[back])).await;
    let mut phase = snapshot
        .phases
        .iter()
        .find(|phase| phase.name == "review")
        .expect("the FEAT graph has a `review` phase")
        .clone();
    phase.gate_effective = Gate::Never;
    let ctx = GateContext {
        store: &store,
        clock: &SystemClock,
        run: &run,
        snapshot: &snapshot,
        user: ids::USER,
        box_id: ids::BOX,
        fence: StepFence::Unleased,
        walk: None,
        end: None::<&super::NoEnd>,
    };
    // `plan` has no row: a decision skipped it.
    let review = step_of(
        &store,
        ids::RUN_4,
        (3, 1, 0),
        "review",
        &[StepStatus::Running],
    )
    .await;

    let landing = super::apply(&ctx, &review, &phase, Settle::Ok { note: None })
        .await
        .expect("the park and the note are written");
    assert_eq!(
        landing,
        super::Landing::Rest(Rest {
            run: RunStatus::AwaitingApproval,
            position: Some(3),
            failure: None,
        }),
        "a loop that never ran is not exhausted"
    );
    let notes = notes_of_run_4(&store, &run).await;
    assert!(
        !notes.iter().any(|body| body.contains("loop exhausted")),
        "no escalation note: {notes:?}"
    );
    assert!(
        notes.iter().any(|body| body
            == "step `review` attempt 1 waits on you: approve walks on (`plan` never ran, \
                    so there is no loop back to it); reject or accept artifact declines it, and \
                    the step's work lands either way; retry redoes the step"),
        "{notes:?}"
    );
}

/// R1 (E1): with two forward `asks_you` edges and no back one (resolve refuses a back edge
/// beside another `asks_you` edge), the stop note names both targets and says reject
/// declines them; nothing escalates.
#[tokio::test]
async fn two_forward_asks_you_targets_are_both_named_in_the_stop_note() {
    use crate::command::Rest;
    use htui_core::model::{EdgeKind, Gate, RunStatus};
    let store = MemStore::demo();
    let extra = [
        loop_edge("prd", "implement", EdgeKind::AsksYou, None),
        loop_edge("prd", "review", EdgeKind::AsksYou, None),
    ];
    let (run, snapshot) = run_4_with(&store, feat_edges(None, &extra)).await;
    let mut phase = snapshot
        .phases
        .iter()
        .find(|phase| phase.name == "prd")
        .expect("the FEAT graph has a `prd` phase")
        .clone();
    phase.gate_effective = Gate::Never;
    let ctx = GateContext {
        store: &store,
        clock: &SystemClock,
        run: &run,
        snapshot: &snapshot,
        user: ids::USER,
        box_id: ids::BOX,
        fence: StepFence::Unleased,
        walk: None,
        end: None::<&super::NoEnd>,
    };
    let prd = step_of(&store, ids::RUN_4, (0, 1, 0), "prd", &[StepStatus::Running]).await;

    let landing = super::apply(&ctx, &prd, &phase, Settle::Ok { note: None })
        .await
        .expect("the park and the note are written");
    assert_eq!(
        landing,
        super::Landing::Rest(Rest {
            run: RunStatus::AwaitingApproval,
            position: Some(0),
            failure: None,
        })
    );
    let notes = notes_of_run_4(&store, &run).await;
    assert!(
        notes.iter().any(|body| body
            == "step `prd` attempt 1 waits on you: approve takes `implement`, `review`; \
                    reject or accept artifact declines them, and the step's work lands either \
                    way; retry redoes the step"),
        "{notes:?}"
    );
}

/// MOD-138 M2 blueprint A3 and §3.4: on a node that reads its verdict (it has a
/// `changes_requested` edge) a reject loops over that edge and never declines, so the stop
/// note says so: accept artifact declines, reject loops back to the `changes_requested`
/// target.
#[tokio::test]
async fn a_verdict_reading_asks_you_stop_says_that_reject_loops() {
    use htui_core::model::{EdgeKind, Gate};
    let store = MemStore::demo();
    let extra = [
        loop_edge("review", "implement", EdgeKind::ChangesRequested, Some(2)),
        loop_edge("review", "plan", EdgeKind::AsksYou, Some(2)),
    ];
    let (run, snapshot) = run_4_with(&store, feat_edges(None, &extra)).await;
    let mut phase = snapshot
        .phases
        .iter()
        .find(|phase| phase.name == "review")
        .expect("the FEAT graph has a `review` phase")
        .clone();
    phase.gate_effective = Gate::Never;
    let ctx = GateContext {
        store: &store,
        clock: &SystemClock,
        run: &run,
        snapshot: &snapshot,
        user: ids::USER,
        box_id: ids::BOX,
        fence: StepFence::Unleased,
        walk: None,
        end: None::<&super::NoEnd>,
    };
    step_of(
        &store,
        ids::RUN_4,
        (1, 1, 0),
        "plan",
        &[StepStatus::Running, StepStatus::Done],
    )
    .await;
    let review = step_of(
        &store,
        ids::RUN_4,
        (3, 1, 0),
        "review",
        &[StepStatus::Running],
    )
    .await;

    super::apply(&ctx, &review, &phase, Settle::Ok { note: None })
        .await
        .expect("the park and the note are written");
    let notes = notes_of_run_4(&store, &run).await;
    assert!(
        notes.iter().any(|body| body
            == "step `review` attempt 1 waits on you: approve takes `plan` (loops back); \
                    accept artifact declines it, and the step's work lands; reject loops back \
                    to `implement`; retry redoes the step"),
        "{notes:?}"
    );
}

/// The stop reasons are read out of an `item_note` by a human and asserted by criterion 7.
#[test]
fn loop_stop_display_is_what_the_note_carries() {
    assert_eq!(LoopStop::Exhausted.to_string(), "exhausted");
    assert_eq!(LoopStop::NoProgressHash.to_string(), "no_progress_hash");
    assert_eq!(LoopStop::NoProgressReview.to_string(), "no_progress_review");
}

/// A walk whose answer to [`super::WalkPark::shares_park`] a case sets.
#[derive(Debug)]
struct Walk(bool);

impl super::WalkPark for Walk {
    fn shares_park(&self, _run: htui_core::model::RunId) -> bool {
        self.0
    }
}

/// `RUN_4`, the fixture's live run, as read, with its snapshot; then parked by another
/// writer: the shape a gate park meets when a sibling, or a stranger, parked the run first.
async fn parked_by_another_writer(store: &MemStore) -> (Run, GraphSnapshot) {
    use htui_core::model::RunStatus;
    let run = store
        .run(ids::RUN_4)
        .await
        .expect("MemStore never fails a read")
        .expect("RUN_4 exists");
    let snapshot = serde_json::from_value(run.graph_snapshot.clone().expect("a graph run"))
        .expect("the fixture snapshot is a `GraphSnapshot`");
    assert!(
        store
            .transition_run(
                ids::RUN_4,
                RunStatus::Running,
                RunStatus::AwaitingApproval,
                epoch()
            )
            .await
            .expect("RUN_4 exists"),
        "RUN_4 is `running` in the fixture"
    );
    (run, snapshot)
}

/// The status of `RUN_4`'s row `id`.
async fn status_of_4(store: &MemStore, id: htui_core::model::StepId) -> StepStatus {
    store
        .run_steps(ids::RUN_4)
        .await
        .expect("RUN_4 exists")
        .into_iter()
        .find(|row| row.id == id)
        .expect("the row exists")
        .status
}

/// MOD-138 M3 D3 (F6, T3 repair 1): a gate park over a run that already reads
/// `awaiting_approval`. Only a walk whose sibling may have parked it moves the step alone;
/// outside a walk, or in one with no sibling to have parked it, the run is another writer's
/// and plan D125's `StaleWrite` stands, the step unmoved.
#[tokio::test]
async fn a_park_over_a_run_another_writer_parked_is_stale_unless_a_sibling_may_have() {
    use crate::command::{EngineError, Rest};
    use htui_core::model::{Gate, RunStatus};

    for (walk, parks) in [
        (None, false),
        (Some(Walk(false)), false),
        (Some(Walk(true)), true),
    ] {
        let store = MemStore::demo();
        let (run, snapshot) = parked_by_another_writer(&store).await;
        let mut phase = snapshot.phases[0].clone();
        phase.gate_effective = Gate::Always;
        phase.retry_limit = 0;
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: walk.as_ref().map(|walk| walk as &dyn super::WalkPark),
            end: None::<&super::NoEnd>,
        };
        let running = step_of(
            &store,
            ids::RUN_4,
            (phase.position, 1, 0),
            &phase.name,
            &[StepStatus::Running],
        )
        .await;
        let landed = super::apply(&ctx, &running, &phase, Settle::Ok { note: None }).await;
        if parks {
            assert!(
                matches!(
                    landed,
                    Ok(super::Landing::Rest(Rest {
                        run: RunStatus::AwaitingApproval,
                        ..
                    }))
                ),
                "{landed:?}"
            );
            assert_eq!(
                status_of_4(&store, running.id).await,
                StepStatus::AwaitingApproval
            );
        } else {
            assert!(
                matches!(
                    &landed,
                    Err(EngineError::StaleWrite { row, from, to, .. })
                        if row == "the run" && from == "running" && to == "awaiting_approval"
                ),
                "{walk:?}: {landed:?}"
            );
            assert_eq!(status_of_4(&store, running.id).await, StepStatus::Running);
        }
    }
}

/// MOD-138 M3 D3 (F6, T3 repair 1), plan D125: an escalation over a run another writer
/// parked stops with `StaleWrite` outside a walk that shares the park, with no item move and
/// no note; inside one it blocks the item and writes its note.
#[tokio::test]
async fn an_escalation_over_a_run_another_writer_parked_is_stale_outside_a_walk() {
    use crate::command::EngineError;
    use htui_core::model::{EdgeKind, SnapshotEdge, Status};

    for (walk, escalates) in [(None, false), (Some(Walk(true)), true)] {
        let store = MemStore::demo();
        let (run, snapshot) = parked_by_another_writer(&store).await;
        let item_id = run.item_id.expect("RUN_4 has an item");
        let target = snapshot.phases[0].clone();
        let edge = SnapshotEdge {
            from: snapshot.phases[1].name.clone(),
            to: target.name.clone(),
            kind: EdgeKind::Fails,
            predicate: None,
            loop_limit: Some(1),
        };
        let item = |store: &MemStore| {
            let store = store.clone();
            async move {
                store
                    .item(item_id)
                    .await
                    .expect("MemStore never fails a read")
                    .expect("the fixture holds the item")
                    .status
            }
        };
        let before = item(&store).await;
        let notes = store
            .notes(item_id)
            .await
            .expect("MemStore never fails a read")
            .len();
        let ctx = GateContext {
            store: &store,
            clock: &SystemClock,
            run: &run,
            snapshot: &snapshot,
            user: ids::USER,
            box_id: ids::BOX,
            fence: StepFence::Unleased,
            walk: walk.as_ref().map(|walk| walk as &dyn super::WalkPark),
            end: None::<&super::NoEnd>,
        };
        let source = step_of(
            &store,
            ids::RUN_4,
            (snapshot.phases[1].position, 1, 0),
            &edge.from,
            &[StepStatus::Running, StepStatus::Failed],
        )
        .await;
        let escalated = super::escalate(
            &ctx,
            &source,
            &target,
            &edge,
            1,
            LoopStop::Exhausted,
            epoch(),
        )
        .await;
        let after = store
            .notes(item_id)
            .await
            .expect("MemStore never fails a read")
            .len();
        if escalates {
            assert!(
                matches!(escalated, Ok(LoopOutcome::Escalated { .. })),
                "{escalated:?}"
            );
            assert_eq!(after, notes + 1, "the escalation's note");
            if before == Status::Open {
                assert_eq!(item(&store).await, Status::Blocked);
            }
        } else {
            assert!(
                matches!(&escalated, Err(EngineError::StaleWrite { row, .. }) if row == "the run"),
                "{escalated:?}"
            );
            assert_eq!(after, notes, "no note after the refused move");
            assert_eq!(item(&store).await, before, "no item move");
        }
    }
}

/// `RUN_3` as the demo fixture holds it, and its decoded snapshot.
fn run_3() -> (Run, GraphSnapshot) {
    let run = demo_data()
        .runs
        .into_iter()
        .find(|row| row.id == ids::RUN_3)
        .expect("the fixture holds RUN_3");
    let snapshot = serde_json::from_value(run.graph_snapshot.clone().expect("a graph run"))
        .expect("the fixture snapshot is a `GraphSnapshot`");
    (run, snapshot)
}

/// Inserts a `phase_name` row of `RUN_3` at `(position, attempt, fanout_index)` and walks it
/// through `path` with legal compare-and-sets, starting from `pending`.
async fn step_at(
    store: &MemStore,
    position: i32,
    phase_name: &str,
    attempt: i32,
    fanout_index: i32,
    path: &[StepStatus],
) -> RunStep {
    step_of(
        store,
        ids::RUN_3,
        (position, attempt, fanout_index),
        phase_name,
        path,
    )
    .await
}

/// [`step_at`] on any fixture run: a `phase_name` row of `run_id` at `(position, attempt,
/// fanout_index)`, walked through `path` from `pending`.
async fn step_of(
    store: &MemStore,
    run_id: htui_core::model::RunId,
    (position, attempt, fanout_index): (i32, i32, i32),
    phase_name: &str,
    path: &[StepStatus],
) -> RunStep {
    let row = store
        .create_step(NewRunStep {
            id: htui_core::model::StepId::new(),
            run_id,
            position,
            attempt,
            fanout_index,
            phase_name: phase_name.to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("opus".to_owned()),
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("the slot has room for this row");
    let mut from = StepStatus::Pending;
    for &to in path {
        assert!(
            store
                .transition_step(row.id, from, to, epoch())
                .await
                .expect("a legal move"),
            "`{from} -> {to}` applied"
        );
        from = to;
    }
    row
}

/// A `research` row of `RUN_3` at `(0, attempt, fanout_index)`: [`step_at`] at position 0.
async fn step(store: &MemStore, attempt: i32, fanout_index: i32, path: &[StepStatus]) -> RunStep {
    step_at(store, 0, "research", attempt, fanout_index, path).await
}

/// Writes `body` as a `kind` document of `RUN_3`'s item (`HTUI_ANA_1`), produced by `by` or
/// by hand. The store allocates the version, so write order is version order.
async fn produce(store: &MemStore, kind: &str, by: Option<&RunStep>, body: &str) {
    store
        .write_document(NewDocument {
            id: DocumentId::new(),
            item_id: ids::HTUI_ANA_1,
            kind: kind.to_owned(),
            title: kind.to_owned(),
            body: body.to_owned(),
            produced_by_step_id: by.map(|step| step.id),
            created_by: ids::USER,
            created_at: epoch(),
        })
        .await
        .expect("the item, the step and the user exist");
}

/// A `review` row of `RUN_3` at `(3, attempt, 0)`, parked and then answered `outcome`, which is
/// how every review that reaches the loop is marked (`Rejected`) and how a retried one is
/// (`Retried`).
async fn review_at(store: &MemStore, attempt: i32, outcome: GateOutcome) -> RunStep {
    let row = step_at(
        store,
        3,
        "review",
        attempt,
        0,
        &[StepStatus::Running, StepStatus::AwaitingApproval],
    )
    .await;
    assert!(
        store
            .answer_gate(row.id, outcome, None, epoch())
            .await
            .expect("the row exists"),
        "the row was awaiting an answer"
    );
    row
}

/// The status of every `RUN_3` row, by id.
async fn status_of(store: &MemStore, id: htui_core::model::StepId) -> StepStatus {
    store
        .run_steps(ids::RUN_3)
        .await
        .expect("RUN_3 exists")
        .into_iter()
        .find(|row| row.id == id)
        .expect("the row exists")
        .status
}

/// Plan D66: `RUN_3`'s slot `(0, 1)` retires whole — the `done` winner, a third candidate
/// still `pending`, and the `done` judge are superseded; the loser that is already
/// `superseded` is left as it is.
#[tokio::test]
async fn retire_supersedes_every_candidate_and_the_judge_of_the_slot() {
    let store = MemStore::demo();
    let (run, snapshot) = run_3();
    let ctx = GateContext {
        store: &store,
        clock: &SystemClock,
        run: &run,
        snapshot: &snapshot,
        user: ids::USER,
        box_id: ids::BOX,
        fence: StepFence::Unleased,
        walk: None,
        end: None::<&super::NoEnd>,
    };
    let third = step(&store, 1, 2, &[]).await;
    let judge = step(&store, 1, -1, &[StepStatus::Running, StepStatus::Done]).await;

    let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
    retire_slot(&ctx, &steps, 0, epoch())
        .await
        .expect("every move is legal");

    for id in [
        ids::STEP_R3_RESEARCH_A,
        ids::STEP_R3_RESEARCH_B,
        third.id,
        judge.id,
    ] {
        assert_eq!(status_of(&store, id).await, StepStatus::Superseded);
    }
    retire_slot(&ctx, &steps, 7, epoch())
        .await
        .expect("a position with no rows is nothing to retire");
}

/// M2 D5's split, applied to a group: `running` and `failed` rows — candidates and the judge —
/// are cancelled, and only the latest attempt's slot is touched.
#[tokio::test]
async fn retire_cancels_a_failed_candidate_and_a_failed_judge() {
    let store = MemStore::demo();
    let (run, snapshot) = run_3();
    let ctx = GateContext {
        store: &store,
        clock: &SystemClock,
        run: &run,
        snapshot: &snapshot,
        user: ids::USER,
        box_id: ids::BOX,
        fence: StepFence::Unleased,
        walk: None,
        end: None::<&super::NoEnd>,
    };
    let live = step(&store, 2, 0, &[StepStatus::Running]).await;
    let failed = step(&store, 2, 1, &[StepStatus::Running, StepStatus::Failed]).await;
    let judge = step(&store, 2, -1, &[StepStatus::Running, StepStatus::Failed]).await;

    let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
    retire_slot(&ctx, &steps, 0, epoch())
        .await
        .expect("every move is legal");

    for id in [live.id, failed.id, judge.id] {
        assert_eq!(status_of(&store, id).await, StepStatus::Cancelled);
    }
    assert_eq!(
        status_of(&store, ids::STEP_R3_RESEARCH_A).await,
        StepStatus::Done,
        "attempt 1 is not the latest slot and is left alone"
    );
    assert_eq!(
        status_of(&store, ids::STEP_R3_RESEARCH_B).await,
        StepStatus::Superseded
    );
}

/// MOD-139 M2 D11 (ANA-33 §7.3: "That includes their parts and plans"): retiring a planner's
/// slot retires its parts' latest attempts by the same status split and abandons its plans;
/// an older attempt of a part stays as it is.
#[tokio::test]
async fn retire_takes_a_planners_parts_and_abandons_its_plans() {
    use htui_core::model::{
        NewRunPlan, PlanAdmission, PlanScope, PlanStatus, PlanToAdmit, RunPlanId, StepId,
    };

    let store = MemStore::demo();
    let (run, snapshot) = run_3();
    let ctx = GateContext {
        store: &store,
        clock: &SystemClock,
        run: &run,
        snapshot: &snapshot,
        user: ids::USER,
        box_id: ids::BOX,
        fence: StepFence::Unleased,
        walk: None,
        end: None::<&super::NoEnd>,
    };
    let row = |position: i32, attempt: i32, name: &str, role, parent| NewRunStep {
        id: StepId::new(),
        run_id: ids::RUN_3,
        position,
        attempt,
        fanout_index: 0,
        phase_name: name.to_owned(),
        agent_id: Some(ids::AGENT_CLAUDE),
        model: Some("opus".to_owned()),
        role,
        parent_step_id: parent,
        node_key: Some(name.to_owned()),
    };
    let planner = store
        .create_step(row(20, 1, "implement:plan", StepRole::Planner, None))
        .await
        .expect("the slot has room for the planner");
    assert!(
        store
            .transition_step(
                planner.id,
                StepStatus::Pending,
                StepStatus::Running,
                epoch()
            )
            .await
            .expect("a legal move")
    );
    let (done, failed) = (
        row(21, 1, "implement/api", StepRole::Part, Some(planner.id)),
        row(22, 1, "implement/ui", StepRole::Part, Some(planner.id)),
    );
    let (done_id, older_id) = (done.id, failed.id);
    let body = crate::divide::plan_body(&[]);
    store
        .admit_plan(
            StepFence::Unleased,
            PlanAdmission {
                run_id: ids::RUN_3,
                planner_step_id: planner.id,
                plan: PlanToAdmit::New(NewRunPlan {
                    id: RunPlanId::new(),
                    run_id: ids::RUN_3,
                    revision: 0,
                    planner_step_id: planner.id,
                    scope: PlanScope::Parts,
                    base_position: 21,
                    digest: crate::divide::plan_digest(&body),
                    body,
                }),
                base_refs: serde_json::json!({}),
                parts: vec![done, failed],
                at: epoch(),
            },
        )
        .await
        .expect("the planner is running and the parts are well formed");
    let walk = |id, path: &'static [StepStatus]| {
        let store = &store;
        async move {
            let mut from = StepStatus::Pending;
            for &to in path {
                assert!(
                    store
                        .transition_step(id, from, to, epoch())
                        .await
                        .expect("a legal move")
                );
                from = to;
            }
        }
    };
    walk(done_id, &[StepStatus::Running, StepStatus::Done]).await;
    walk(older_id, &[StepStatus::Running, StepStatus::Failed]).await;
    let latest = store
        .create_step(row(22, 2, "implement/ui", StepRole::Part, Some(planner.id)))
        .await
        .expect("attempt 2 has room");
    walk(latest.id, &[StepStatus::Running, StepStatus::Failed]).await;

    let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
    retire_slot(&ctx, &steps, 20, epoch())
        .await
        .expect("every move is legal");

    assert_eq!(status_of(&store, planner.id).await, StepStatus::Superseded);
    assert_eq!(status_of(&store, done_id).await, StepStatus::Superseded);
    assert_eq!(status_of(&store, latest.id).await, StepStatus::Cancelled);
    assert_eq!(
        status_of(&store, older_id).await,
        StepStatus::Failed,
        "an older attempt stays as it is"
    );
    let plans = store.run_plans(ids::RUN_3).await.expect("RUN_3 exists");
    assert_eq!(
        plans.iter().map(|plan| plan.status).collect::<Vec<_>>(),
        [PlanStatus::Abandoned]
    );
}

/// MOD-139 M2 R1 (F-8, blueprint A6): a planner's slot retires its parts and abandons its plans
/// **before** the planner row, so a retirement a store error cut short leaves the planner
/// `done` (still the loop's source, read `failed` by its exhausted part) and the next call
/// replays it whole; a third call over retired rows is a no-op.
#[tokio::test]
async fn a_cut_short_planner_retirement_replays() {
    use htui_core::model::{
        NewRunPlan, PlanAdmission, PlanScope, PlanStatus, PlanToAdmit, RunPlanId, StepId,
    };
    use htui_core::store::mem::MemFault;

    let store = MemStore::demo();
    let (run, snapshot) = run_3();
    let ctx = GateContext {
        store: &store,
        clock: &SystemClock,
        run: &run,
        snapshot: &snapshot,
        user: ids::USER,
        box_id: ids::BOX,
        fence: StepFence::Unleased,
        walk: None,
        end: None::<&super::NoEnd>,
    };
    let row = |position: i32, name: &str, role, parent| NewRunStep {
        id: StepId::new(),
        run_id: ids::RUN_3,
        position,
        attempt: 1,
        fanout_index: 0,
        phase_name: name.to_owned(),
        agent_id: Some(ids::AGENT_CLAUDE),
        model: Some("opus".to_owned()),
        role,
        parent_step_id: parent,
        node_key: Some(name.to_owned()),
    };
    let planner = store
        .create_step(row(20, "implement:plan", StepRole::Planner, None))
        .await
        .expect("the slot has room for the planner");
    assert!(
        store
            .transition_step(
                planner.id,
                StepStatus::Pending,
                StepStatus::Running,
                epoch()
            )
            .await
            .expect("a legal move")
    );
    let (done, failed) = (
        row(21, "implement/api", StepRole::Part, Some(planner.id)),
        row(22, "implement/ui", StepRole::Part, Some(planner.id)),
    );
    let (done_id, failed_id) = (done.id, failed.id);
    let body = crate::divide::plan_body(&[]);
    store
        .admit_plan(
            StepFence::Unleased,
            PlanAdmission {
                run_id: ids::RUN_3,
                planner_step_id: planner.id,
                plan: PlanToAdmit::New(NewRunPlan {
                    id: RunPlanId::new(),
                    run_id: ids::RUN_3,
                    revision: 0,
                    planner_step_id: planner.id,
                    scope: PlanScope::Parts,
                    base_position: 21,
                    digest: crate::divide::plan_digest(&body),
                    body,
                }),
                base_refs: serde_json::json!({}),
                parts: vec![done, failed],
                at: epoch(),
            },
        )
        .await
        .expect("the planner is running and the parts are well formed");
    for (id, path) in [
        (done_id, [StepStatus::Running, StepStatus::Done]),
        (failed_id, [StepStatus::Running, StepStatus::Failed]),
    ] {
        let mut from = StepStatus::Pending;
        for to in path {
            assert!(
                store
                    .transition_step(id, from, to, epoch())
                    .await
                    .expect("a legal move")
            );
            from = to;
        }
    }
    let plan_statuses = async || {
        store
            .run_plans(ids::RUN_3)
            .await
            .expect("RUN_3 exists")
            .iter()
            .map(|plan| plan.status)
            .collect::<Vec<_>>()
    };

    store.set_fault(MemFault::TransitionStep(failed_id), true);
    let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
    let cut = retire_slot(&ctx, &steps, 20, epoch()).await;
    assert!(
        matches!(
            cut,
            Err(crate::command::EngineError::Store(
                htui_core::store::StoreError::Unreachable(_)
            ))
        ),
        "{cut:?}"
    );
    assert_eq!(
        status_of(&store, planner.id).await,
        StepStatus::Done,
        "the planner, the loop's source, is retired last"
    );
    assert_eq!(status_of(&store, failed_id).await, StepStatus::Failed);
    assert_eq!(plan_statuses().await, [PlanStatus::Admitted]);
    store.set_fault(MemFault::TransitionStep(failed_id), false);

    for replay in 0..2 {
        let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
        retire_slot(&ctx, &steps, 20, epoch())
            .await
            .unwrap_or_else(|err| panic!("replay {replay} retires: {err}"));
        assert_eq!(status_of(&store, planner.id).await, StepStatus::Superseded);
        assert_eq!(status_of(&store, done_id).await, StepStatus::Superseded);
        assert_eq!(status_of(&store, failed_id).await, StepStatus::Cancelled);
        assert_eq!(plan_statuses().await, [PlanStatus::Abandoned]);
    }
}

/// Plan D66: the hash half compares the winners of attempts 1 and 2. Attempt 2's winner sits
/// at index 1, so reading index 0 — the pre-fan-out `at()` — would answer the opposite in both
/// halves of this case.
#[tokio::test]
async fn no_progress_compares_the_two_winners_not_index_zero() {
    let store = MemStore::demo();
    let (mut run, snapshot) = run_3();
    let repo = RepoId::new();
    store
        .create_repo(NewRepo {
            id: repo,
            project_id: run.project_id,
            name: "htui".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the demo project has no repo yet");
    run.repo_scope = vec![repo];
    let ctx = GateContext {
        store: &store,
        clock: &SystemClock,
        run: &run,
        snapshot: &snapshot,
        user: ids::USER,
        box_id: ids::BOX,
        fence: StepFence::Unleased,
        walk: None,
        end: None::<&super::NoEnd>,
    };
    let settled = [StepStatus::Running, StepStatus::Done];
    let loser = step(&store, 2, 0, &settled).await;
    let winner = step(&store, 2, 1, &settled).await;
    store
        .select_fanout(ids::RUN_3, 0, 2, winner.id, None)
        .await
        .expect("index 1 is a settled candidate of (0, 2)");
    let record = |step, after: &str| {
        let rows = [RunStepCommit {
            run_step_id: step,
            repo_id: repo,
            before_hash: "base".to_owned(),
            after_hash: Some(after.to_owned()),
        }];
        let store = &store;
        async move {
            store
                .record_commits(StepFence::Unleased, step, &rows)
                .await
                .expect("recorded")
        }
    };
    let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");

    // Attempt 1's winner (index 0, `selected`) and attempt 2's loser agree; the winner moved.
    record(ids::STEP_R3_RESEARCH_A, "same").await;
    record(loser.id, "same").await;
    record(winner.id, "moved").await;
    assert_eq!(
        no_progress(&ctx, &steps, 0, 1, 2).await.expect("reads"),
        None,
        "the winner made progress, whatever index 0 did"
    );

    // And the other way round: the winner repeats attempt 1, index 0 does not.
    record(loser.id, "moved").await;
    record(winner.id, "same").await;
    assert_eq!(
        no_progress(&ctx, &steps, 0, 1, 2).await.expect("reads"),
        Some(LoopStop::NoProgressHash),
        "the winner repeated attempt 1's winner"
    );
}

/// CLEAN-4 (plan D5): the review half reads every version, not the latest per kind. Two
/// reviews of this loop that differ only in `\r\n` against `\n` are one review after
/// `canonical`, so the loop stops on `no_progress_review`. `RUN_3` holds no repo, so the hash
/// half cannot decide, and the review half is the one that answers.
#[tokio::test]
async fn no_progress_review_fires_on_reviews_equal_after_canonicalisation() {
    let store = MemStore::demo();
    let (run, snapshot) = run_3();
    assert!(
        run.repo_scope.is_empty(),
        "the hash half answers false on an empty scope, so it cannot be what fires"
    );
    let review = snapshot
        .phases
        .iter()
        .find(|phase| phase.position == 3)
        .expect("the FEAT snapshot has a position 3");
    assert_eq!(
        (review.name.as_str(), review.output_kind.as_str()),
        ("review", "review")
    );
    let ctx = GateContext {
        store: &store,
        clock: &SystemClock,
        run: &run,
        snapshot: &snapshot,
        user: ids::USER,
        box_id: ids::BOX,
        fence: StepFence::Unleased,
        walk: None,
        end: None::<&super::NoEnd>,
    };
    let first = review_at(&store, 1, GateOutcome::Rejected).await;
    let second = review_at(&store, 2, GateOutcome::Rejected).await;
    produce(
        &store,
        "review",
        Some(&first),
        "---\r\nverdict: request-changes\r\n---\r\nno tests\r\n",
    )
    .await;
    produce(
        &store,
        "review",
        Some(&second),
        "---\nverdict: request-changes\n---\nno tests\n",
    )
    .await;
    let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");

    assert_eq!(
        no_progress(&ctx, &steps, 2, 3, 2).await.expect("reads"),
        Some(LoopStop::NoProgressReview),
        "the two reviews differ only in line endings, which `canonical` erases"
    );
}

/// CLEAN-4 (plan D5), the two ways the review half must still answer no: two reviews of this
/// loop that say different things, and `review`-kind documents from outside `review_position`
/// (the implement at position 2, and one written by hand) whose body would make the top two
/// identical if they were counted. The last leg is the control: a third review of this loop
/// that repeats the second *is* read, so the `None`s above come from the filter and not from
/// an empty read.
#[tokio::test]
async fn no_progress_review_counts_only_this_loops_reviews() {
    const SECOND: &str = "---\nverdict: request-changes\n---\nstill no tests\n";
    let store = MemStore::demo();
    let (run, snapshot) = run_3();
    let ctx = GateContext {
        store: &store,
        clock: &SystemClock,
        run: &run,
        snapshot: &snapshot,
        user: ids::USER,
        box_id: ids::BOX,
        fence: StepFence::Unleased,
        walk: None,
        end: None::<&super::NoEnd>,
    };
    let first = review_at(&store, 1, GateOutcome::Rejected).await;
    let second = review_at(&store, 2, GateOutcome::Rejected).await;
    produce(
        &store,
        "review",
        Some(&first),
        "---\nverdict: request-changes\n---\nno tests\n",
    )
    .await;
    produce(&store, "review", Some(&second), SECOND).await;
    let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
    assert_eq!(
        no_progress(&ctx, &steps, 2, 3, 2).await.expect("reads"),
        None,
        "the second review says something the first did not"
    );

    // A newer document of another kind by the second review, repeating the first review: the
    // review half reads the review phase's `output_kind`, not whatever the row wrote last.
    produce(
        &store,
        "plan",
        Some(&second),
        "---\nverdict: request-changes\n---\nno tests\n",
    )
    .await;
    let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
    assert_eq!(
        no_progress(&ctx, &steps, 2, 3, 2).await.expect("reads"),
        None,
        "a document of another kind is not the review"
    );

    // Two higher versions of kind `review` repeating the second: one by the implement at
    // position 2, one by hand. Neither is a review of this loop.
    let implement = step_at(
        &store,
        2,
        "implement",
        2,
        0,
        &[StepStatus::Running, StepStatus::Done],
    )
    .await;
    produce(&store, "review", Some(&implement), SECOND).await;
    produce(&store, "review", None, SECOND).await;
    let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
    assert_eq!(
        no_progress(&ctx, &steps, 2, 3, 2).await.expect("reads"),
        None,
        "a `review`-kind document from outside `review_position` is not a review of this loop"
    );

    // The control: a third review of this loop that repeats the second.
    let third = review_at(&store, 3, GateOutcome::Rejected).await;
    produce(&store, "review", Some(&third), SECOND).await;
    let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");
    assert_eq!(
        no_progress(&ctx, &steps, 2, 3, 3).await.expect("reads"),
        Some(LoopStop::NoProgressReview),
        "the two latest reviews of this loop repeat each other, whatever lies between them"
    );
}

/// CLEAN-4 review M-1: the review half compares the reviews of two loop turns, not the two
/// latest review documents. A review answered `Retried` sits between them here and repeats the
/// last one, so reading the two latest documents would compare that pair and stop a loop that
/// made progress; only the rows answered `Rejected` are loop turns.
#[tokio::test]
async fn no_progress_review_skips_a_retried_review() {
    let store = MemStore::demo();
    let (run, snapshot) = run_3();
    let ctx = GateContext {
        store: &store,
        clock: &SystemClock,
        run: &run,
        snapshot: &snapshot,
        user: ids::USER,
        box_id: ids::BOX,
        fence: StepFence::Unleased,
        walk: None,
        end: None::<&super::NoEnd>,
    };
    let first = review_at(&store, 1, GateOutcome::Rejected).await;
    produce(&store, "review", Some(&first), "no tests").await;
    let retried = review_at(&store, 2, GateOutcome::Retried).await;
    produce(&store, "review", Some(&retried), "tests added").await;
    let last = review_at(&store, 3, GateOutcome::Rejected).await;
    produce(&store, "review", Some(&last), "tests added").await;
    let steps = store.run_steps(ids::RUN_3).await.expect("RUN_3 exists");

    assert_eq!(
        no_progress(&ctx, &steps, 2, 3, 2).await.expect("reads"),
        None,
        "the two rejected reviews differ; the retried one between them is not a loop turn"
    );

    // A promoted review's chat rewrites the first turn's review to repeat the last one: the
    // turn is read through its newest version, so the two turns now agree.
    produce(&store, "review", Some(&first), "tests added").await;
    assert_eq!(
        no_progress(&ctx, &steps, 2, 3, 2).await.expect("reads"),
        Some(LoopStop::NoProgressReview),
        "each turn is read through the newest review it produced"
    );
}

/// Plan D125 (review H1): every compare-and-set of the gate honours `Ok(false)`. A row another
/// writer moved first — the stranger's sweep failing attempt 1 after this walk's lease lapsed —
/// is a `StaleWrite`, and the gate writes nothing past the refused move: no `done`, no park,
/// no `finish_run`.
#[tokio::test]
async fn a_stale_compare_and_set_in_the_gate_is_a_stale_write() {
    use crate::command::EngineError;
    use htui_core::model::{Gate, RunStatus};

    let (run, snapshot) = run_3();
    let phase_with = |gate: Gate| {
        let mut phase = snapshot.phases[0].clone();
        phase.gate_effective = gate;
        phase.retry_limit = 0;
        phase
    };
    let stale = |refused: &EngineError, row: &str, from: &str, to: &str| {
        assert!(
            matches!(
                refused,
                EngineError::StaleWrite { run: stale, row: got, from: f, to: t }
                    if *stale == ids::RUN_3 && got == row && f == from && t == to
            ),
            "{refused}"
        );
    };

    // `never` + ok on a step another writer failed: `running -> done` is refused.
    let store = MemStore::demo();
    let ctx = GateContext {
        store: &store,
        clock: &SystemClock,
        run: &run,
        snapshot: &snapshot,
        user: ids::USER,
        box_id: ids::BOX,
        fence: StepFence::Unleased,
        walk: None,
        end: None::<&super::NoEnd>,
    };
    let failed = step(&store, 2, 0, &[StepStatus::Running, StepStatus::Failed]).await;
    let refused = super::apply(
        &ctx,
        &failed,
        &phase_with(Gate::Never),
        Settle::Ok { note: None },
    )
    .await
    .expect_err("the step is not `running`");
    stale(&refused, &format!("step {}", failed.id), "running", "done");
    assert_eq!(status_of(&store, failed.id).await, StepStatus::Failed);

    // `always` on the same step: the park's first move is refused.
    let refused = super::apply(
        &ctx,
        &failed,
        &phase_with(Gate::Always),
        Settle::Ok { note: None },
    )
    .await
    .expect_err("the step is not `running`");
    stale(
        &refused,
        &format!("step {}", failed.id),
        "running",
        "awaiting_approval",
    );
    assert_eq!(status_of(&store, failed.id).await, StepStatus::Failed);

    // `never` + a verdict: the automatic rejection's park is refused, and nothing is answered.
    let refused = super::apply(
        &ctx,
        &failed,
        &phase_with(Gate::Never),
        Settle::Rejected {
            verdict_line: "verdict: request-changes".to_owned(),
        },
    )
    .await
    .expect_err("the step is not `running`");
    stale(
        &refused,
        &format!("step {}", failed.id),
        "running",
        "awaiting_approval",
    );

    // `never` + failed out of budget on a step another writer finished: no `finish_run`.
    let done = step(&store, 3, 0, &[StepStatus::Running, StepStatus::Done]).await;
    let refused = super::apply(
        &ctx,
        &done,
        &phase_with(Gate::Never),
        Settle::Failed(StepFailure::MissingOutput),
    )
    .await
    .expect_err("the step is not `running`");
    stale(&refused, &format!("step {}", done.id), "running", "failed");
    assert_eq!(status_of(&store, done.id).await, StepStatus::Done);
    let row = store
        .run(ids::RUN_3)
        .await
        .expect("MemStore never fails a read")
        .expect("RUN_3 exists");
    assert_eq!(row.status, RunStatus::Done, "no `finish_run` was written");
    assert_eq!(row.failure, None);

    // A park of a running step whose run another writer moved: `RUN_3` is `done`, not
    // `running`, so the park is refused on the run, and being one transaction (R-5) it
    // writes nothing, the step included.
    let live = step(&store, 4, 0, &[StepStatus::Running]).await;
    let refused = super::apply(
        &ctx,
        &live,
        &phase_with(Gate::Always),
        Settle::Ok { note: None },
    )
    .await
    .expect_err("the run is not `running`");
    stale(&refused, "the run", "running", "awaiting_approval");
    assert_eq!(
        status_of(&store, live.id).await,
        StepStatus::Running,
        "a refused park writes nothing"
    );
}

/// Plan D144 (review L-c): the automatic rejection's `answer_gate` is a compare-and-set on
/// `awaiting_approval` like any other. A step another writer moved off `awaiting_approval`
/// between the park and the answer answers `Ok(false)`, and that is a `StaleWrite`: no
/// `gate_note`, and nothing after it. The test drives `reject_step` itself: no seam lands
/// another writer between `apply`'s park and its answer, nor inside the engine's
/// `fail_judge`, so that both call `reject_step` rests on reading them.
#[tokio::test]
async fn a_stale_automatic_rejection_is_a_stale_write() {
    use crate::command::EngineError;

    let store = MemStore::demo();
    let done = step(&store, 2, 0, &[StepStatus::Running, StepStatus::Done]).await;
    let refused = super::reject_step(
        &store,
        ids::RUN_3,
        done.id,
        "verdict: request-changes".to_owned(),
        chrono::Utc::now(),
    )
    .await
    .expect_err("the step is not `awaiting_approval`");
    assert!(
        matches!(
            &refused,
            EngineError::StaleWrite { run, row, from, to }
                if *run == ids::RUN_3
                    && *row == format!("step {}", done.id)
                    && from == "awaiting_approval"
                    && to == "failed"
        ),
        "{refused}"
    );
    assert_eq!(status_of(&store, done.id).await, StepStatus::Done);
}
