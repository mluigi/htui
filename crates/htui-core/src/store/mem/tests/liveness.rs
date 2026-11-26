//! Heartbeat stamps, event revisions, liveness reads and the step tail.

use super::*;

/// MOD-43 M3 P3: Memory's heartbeat stamps `executor_seen` by `PgStore::touch_box`'s rule:
/// only when the beating role is the box's executor (a missing key is `tui`; JSON `null`, a
/// number, another case or a non-object blob is nobody), while `last_seen_at` always moves.
/// An unknown box is `false` and stamps nothing.
#[test]
fn touch_box_stamps_the_executor_only_for_its_own_role() {
    use crate::model::Executor;

    let at = Utc::now().trunc_subsecs(6) + TimeDelta::days(1);
    let store = MemStore::demo().with_clock(Arc::new(TestClock::at(at)));
    let cases = [
        (json!({}), Executor::Tui, true),
        (json!({}), Executor::Worker, false),
        (json!({ "executor": "tui" }), Executor::Tui, true),
        (json!({ "executor": "worker" }), Executor::Worker, true),
        (json!({ "executor": "worker" }), Executor::Tui, false),
        (json!({ "executor": "Worker" }), Executor::Worker, false),
        (json!({ "executor": null }), Executor::Tui, false),
        (json!({ "executor": null }), Executor::Worker, false),
        (json!({ "executor": 7 }), Executor::Tui, false),
        (json!({ "executor": 7 }), Executor::Worker, false),
        (json!([]), Executor::Tui, false),
        (json!([]), Executor::Worker, false),
    ];
    for (settings, role, stamped) in cases {
        let case = format!("{settings} beaten by {role}");
        let planted = store.write(|state| {
            state.executor_seen.clear();
            let row = state.boxes.get_mut(&ids::BOX).expect("the demo box");
            row.settings = settings;
            row.last_seen_at -= TimeDelta::days(400);
            row.last_seen_at
        });
        assert!(
            store.touch_box(ids::BOX, &role),
            "{case}: the demo box has a row"
        );
        let (seen, executor_seen) = store.read(|state| {
            (
                state.boxes[&ids::BOX].last_seen_at,
                state.executor_seen.get(&ids::BOX).copied(),
            )
        });
        assert!(seen > planted, "{case}: `last_seen_at` always moves");
        assert_eq!(seen, at, "{case}: the stamp is this handle's clock");
        assert_eq!(
            executor_seen,
            stamped.then_some(at),
            "{case}: `executor_seen` is stamped only by the box's own executor"
        );
    }

    assert!(
        !store.touch_box(BoxId::new(), &Executor::Tui),
        "an unknown box has no row to touch"
    );
    assert!(
        store.read(|state| state.executor_seen.is_empty()),
        "an unknown box stamps nothing (the last case left no stamp)"
    );
}

/// One `assistant_text` row of `step` at `seq` (MOD-43 M3).
fn text_row(step: StepId, seq: i32) -> crate::model::SessionEvent {
    crate::model::SessionEvent {
        run_step_id: step,
        seq,
        turn: 0,
        kind: crate::model::EventKind::AssistantText,
        role: crate::model::EventRole::Agent,
        tool_call_id: None,
        payload: json!({ "text": format!("row {seq}") }),
        raw: None,
        at: Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
    }
}

/// MOD-43 M3 P4: `event_stored` is Postgres's `session_event.stored_at`, stamped with this
/// handle's clock for each step a batch inserted at least one row of. A full replay leaves the
/// stamp; a batch that replays one step's rows and inserts another's moves only the other.
#[tokio::test]
async fn event_stored_moves_only_for_a_step_a_batch_inserted_a_row_of() {
    let at = Utc::now().trunc_subsecs(6) + TimeDelta::days(1);
    let clock = Arc::new(TestClock::at(at));
    let store = MemStore::demo().with_clock(clock.clone());
    let run = store
        .create_run(graph_run(ids::HTUI_ANA_2, ids::PROJECT_HTUI, Vec::new()))
        .await
        .expect("the run is created")
        .id;
    let mut steps = Vec::new();
    for position in [0, 1] {
        steps.push(
            store
                .create_step(new_step(run, position, 1, 0))
                .await
                .expect("the step is created")
                .id,
        );
    }
    let [first, second] = steps[..] else {
        unreachable!("two steps")
    };
    let stamp = |step: StepId| store.read(|state| state.event_stored.get(&step).copied());

    let append = async |rows: &[crate::model::SessionEvent]| {
        store
            .append_events(StepFence::Unleased, rows)
            .await
            .expect("the batch lands")
    };
    assert_eq!(append(&[text_row(first, 0), text_row(first, 1)]).await, 2);
    assert_eq!(stamp(first), Some(at), "a batch stamps its step");
    assert_eq!(stamp(second), None, "a step with no row has no stamp");

    clock.advance(TimeDelta::minutes(1));
    assert_eq!(append(&[text_row(first, 0), text_row(first, 1)]).await, 0);
    assert_eq!(
        stamp(first),
        Some(at),
        "a full replay inserted nothing: no move"
    );

    assert_eq!(append(&[text_row(first, 1), text_row(second, 0)]).await, 1);
    assert_eq!(
        (stamp(first), stamp(second)),
        (Some(at), Some(at + TimeDelta::minutes(1))),
        "only the step the batch inserted a row of moves"
    );

    clock.advance(TimeDelta::minutes(1));
    assert_eq!(append(&[text_row(first, 1), text_row(first, 2)]).await, 1);
    assert_eq!(
        stamp(first),
        Some(at + TimeDelta::minutes(2)),
        "one new row is enough"
    );
}

/// MOD-43 M3 P3, P4: `liveness` shows the stamp `MemStore::touch_box` wrote for the box a
/// queued run waits on, at this handle's clock; before the beat it reads "never seen".
#[tokio::test]
async fn liveness_shows_the_executor_stamp_touch_box_wrote() {
    use crate::model::Executor;

    let at = Utc::now().trunc_subsecs(6) + TimeDelta::days(1);
    let clock = Arc::new(TestClock::at(at));
    let store = MemStore::demo().with_clock(clock.clone());
    store.write(|state| {
        state
            .boxes
            .get_mut(&ids::BOX)
            .expect("the demo box")
            .settings = json!({});
    });
    let run = store
        .create_run(graph_run(ids::HTUI_ANA_2, ids::PROJECT_HTUI, Vec::new()))
        .await
        .expect("the run is created")
        .id;
    let read = store.liveness(ids::HTUI_ANA_2).await.expect("the read");
    assert_eq!(read.at, at, "`at` is this handle's clock");
    assert_eq!(
        read.runs.iter().map(|run| run.run).collect::<Vec<_>>(),
        vec![run],
        "the queued run"
    );
    assert_eq!(read.runs[0].waits_on.box_id, ids::BOX);
    assert_eq!(read.runs[0].waits_on.executor, Executor::Tui);
    assert_eq!(
        read.runs[0].waits_on.executor_seen_at, None,
        "never beaten: never seen"
    );

    clock.advance(TimeDelta::seconds(20));
    assert!(store.touch_box(ids::BOX, &Executor::Tui), "the box beats");
    clock.advance(TimeDelta::seconds(5));
    let read = store.liveness(ids::HTUI_ANA_2).await.expect("the read");
    assert_eq!(
        (read.at, read.runs[0].waits_on.executor_seen_at),
        (
            at + TimeDelta::seconds(25),
            Some(at + TimeDelta::seconds(20))
        ),
        "the read shows the beat's stamp, as of its own clock"
    );
}

/// MOD-43 M3 P4, P-FC 2: a running step's deadline is the snapshot phase's whole number in
/// `u32`; `1e20`, `1.5`, `-1` and a `phases` that is not an array read no deadline, never an
/// error and never rounded.
#[tokio::test]
async fn liveness_reads_only_a_whole_u32_deadline() {
    let store = MemStore::demo();
    let run = store
        .create_run(graph_run(ids::HTUI_ANA_2, ids::PROJECT_HTUI, Vec::new()))
        .await
        .expect("the run is created")
        .id;
    assert_eq!(
        store
            .claim_run(
                run,
                ids::BOX,
                Uuid::now_v7(),
                Utc::now(),
                TimeDelta::minutes(5)
            )
            .await
            .expect("the claim"),
        Claim::Admitted
    );
    let step = store
        .create_step(new_step(run, 2, 1, 0))
        .await
        .expect("the step is created")
        .id;
    assert!(
        store
            .transition_step(step, StepStatus::Pending, StepStatus::Running, Utc::now())
            .await
            .expect("the move"),
        "pending -> running"
    );
    let cases = [
        (
            json!([{ "position": 2, "deadline_seconds": 600 }]),
            Some(600),
        ),
        (
            json!([{ "position": 2, "deadline_seconds": 600.0 }]),
            Some(600),
        ),
        (
            json!([{ "position": 2, "deadline_seconds": 4_294_967_295_u64 }]),
            Some(u32::MAX),
        ),
        (json!([{ "position": 1, "deadline_seconds": 600 }]), None),
        (json!([{ "position": 2, "deadline_seconds": 1e20 }]), None),
        (json!([{ "position": 2, "deadline_seconds": 1.5 }]), None),
        (json!([{ "position": 2, "deadline_seconds": -1 }]), None),
        (json!([{ "position": 2, "deadline_seconds": "600" }]), None),
        (json!("oops"), None),
        (json!({ "position": 2, "deadline_seconds": 600 }), None),
        (json!([[{ "position": 2, "deadline_seconds": 600 }]]), None),
        (
            json!([{ "position": 2, "deadline_seconds": 1.5 },
                   { "position": 2, "deadline_seconds": 600 }]),
            None,
        ),
    ];
    for (phases, deadline) in cases {
        assert!(store.set_run_snapshot(run, json!({ "phases": phases })));
        let read = store.liveness(ids::HTUI_ANA_2).await.expect("the read");
        assert_eq!(
            read.runs[0]
                .steps
                .iter()
                .map(|step| (step.step, step.deadline_seconds))
                .collect::<Vec<_>>(),
            vec![(step, deadline)],
            "phases {phases}"
        );
    }
}

/// MOD-43 M2 P3: a `pending` step with no rows answers its status and no rows, and rows
/// appended out of order (`seq` 0, 2, then 1) read back sorted from the asked `seq`.
#[tokio::test]
async fn step_tail_answers_a_bare_step_and_sorts_rows_appended_out_of_order() {
    use crate::model::{EventKind, EventRole, SessionEvent, StepTail};
    use crate::store::StepFence;

    let store = MemStore::demo();
    let run = store
        .create_run(graph_run(ids::HTUI_ANA_2, ids::PROJECT_HTUI, Vec::new()))
        .await
        .expect("the run is created")
        .id;
    let step = store
        .create_step(new_step(run, 0, 1, 0))
        .await
        .expect("the step is created")
        .id;
    assert_eq!(
        store.step_tail(step, 0).await.expect("the tail reads"),
        Some(StepTail {
            run,
            status: StepStatus::Pending,
            events: Vec::new(),
        }),
        "a bare pending step is its status and no rows"
    );

    let row = |seq: i32| SessionEvent {
        run_step_id: step,
        seq,
        turn: 0,
        kind: EventKind::AssistantText,
        role: EventRole::Agent,
        tool_call_id: None,
        payload: json!({ "text": format!("row {seq}") }),
        raw: None,
        at: Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
    };
    for seq in [0, 2, 1] {
        store
            .append_events(StepFence::Unleased, &[row(seq)])
            .await
            .expect("the row lands");
    }
    let tail = store
        .step_tail(step, 1)
        .await
        .expect("the tail reads")
        .expect("the step has a row");
    assert_eq!(tail.run, run);
    assert_eq!(tail.status, StepStatus::Pending);
    assert_eq!(
        tail.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![1, 2],
        "the rows from seq 1, in seq order"
    );
}
