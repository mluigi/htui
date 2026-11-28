//! The `liveness` topic of `pg_criteria`.

use super::*;

/// MOD-43 M3 (P4): `liveness` over Postgres. A run queued for another box (`{"executor":
/// "worker"}`) reads that box's own check-in once its worker beats. A step running there reads
/// the newest `stored_at` among its 64 highest `seq`s: a later row with no stamp (`NULL`, as a
/// row from before migration 0048 reads) does not hide it while it is inside that window, and
/// once 64 later rows push it out the step reads none. A snapshot whose `phases` is not an array,
/// or whose deadline is not a whole number in `u32` (`1e20`, `1.5`, `-1`), reads no deadline
/// instead of failing (P-FC 2).
#[tokio::test(flavor = "multi_thread")]
async fn liveness_reads_another_boxs_check_in_and_a_remote_steps_stored_event() {
    use htui_core::model::{Executor, WaitBox};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let other = BoxId::new();
    sqlx::query(
        "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version, \
                          settings) \
         VALUES ($1, (SELECT id FROM app_user ORDER BY created_at, id LIMIT 1), 'elsewhere', \
                 'linux', '', 'x86_64', '0.0.0', $2)",
    )
    .bind(other.as_uuid())
    .bind(serde_json::json!({ "executor": "worker" }))
    .execute(&db.pool)
    .await
    .expect("plant the worker box");
    let read = |item: ItemId| {
        let store = &db.store;
        async move { store.liveness(item).await.expect("the liveness read") }
    };

    // A run queued for the worker box: never seen, then its worker's beat.
    let waiting = db
        .store
        .mint_item(race_item(ids::KIND_HTUI_FEAT, "queued for elsewhere"))
        .await
        .expect("the mint lands")
        .id;
    db.store
        .create_run(NewRun {
            target_box_id: other,
            ..race_run(waiting)
        })
        .await
        .expect("the run is queued");
    let unseen = WaitBox {
        box_id: other,
        hostname: "elsewhere".to_owned(),
        executor: Executor::Worker,
        executor_seen_at: None,
    };
    assert_eq!(
        read(waiting).await.runs[0].waits_on,
        unseen,
        "the worker box, never seen"
    );
    assert!(
        db.store
            .touch_box(other, &Executor::Worker)
            .await
            .expect("the beat reaches the server"),
        "the worker box has a row"
    );
    let seen: Option<DateTime<Utc>> =
        sqlx::query_scalar("SELECT executor_seen_at FROM box WHERE id = $1")
            .bind(other.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the check-in");
    assert!(seen.is_some(), "the worker's own beat stamps its check-in");
    let after = read(waiting).await;
    assert_eq!(
        after.runs[0].waits_on,
        WaitBox {
            executor_seen_at: seen,
            ..unseen
        },
        "the queued run reads its box's check-in"
    );
    assert!(
        seen <= Some(after.at),
        "`at` is read after the stamp it shows"
    );

    // A step running on the worker box.
    let item = db
        .store
        .mint_item(race_item(ids::KIND_HTUI_FEAT, "runs elsewhere"))
        .await
        .expect("the mint lands")
        .id;
    let run = db
        .store
        .create_run(NewRun {
            target_box_id: other,
            ..race_run(item)
        })
        .await
        .expect("the run is queued")
        .id;
    let owner = uuid::Uuid::now_v7();
    assert_eq!(
        db.store
            .claim_run(run, other, owner, Utc::now(), TimeDelta::minutes(5))
            .await
            .expect("the claim is answered"),
        Claim::Admitted,
        "the worker box claims the run"
    );
    let step = db
        .store
        .create_step(htui_core::model::NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "implement".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: None,
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("create the step")
        .id;
    assert!(
        db.store
            .transition_step(
                step,
                htui_core::model::StepStatus::Pending,
                htui_core::model::StepStatus::Running,
                Utc::now()
            )
            .await
            .expect("the move"),
        "pending -> running"
    );
    let stored = |seq: i32| SessionEvent {
        run_step_id: step,
        seq,
        turn: 0,
        kind: EventKind::AssistantText,
        role: EventRole::Agent,
        tool_call_id: None,
        payload: serde_json::json!({ "text": "remote" }),
        raw: None,
        at: Utc::now(),
    };
    assert_eq!(
        db.store
            .append_events(StepFence::Lease(owner), &[stored(0)])
            .await
            .expect("the row lands"),
        1
    );
    let stamped: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT stored_at FROM session_event WHERE run_step_id = $1 AND seq = 0",
    )
    .bind(step.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("read the stamp");
    assert!(stamped.is_some(), "the column default stamps the insert");
    let unstamped = |from: i32, to: i32| {
        let pool = db.pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO session_event (run_step_id, seq, kind, role, payload, at, stored_at) \
                 SELECT $1, s, 'assistant_text', 'agent', '{}'::jsonb, now(), NULL \
                   FROM generate_series($2::int, $3::int) AS s",
            )
            .bind(step.as_uuid())
            .bind(from)
            .bind(to)
            .execute(&pool)
            .await
            .expect("insert rows with no stamp");
        }
    };
    let last_stored = || async {
        let read = read(item).await;
        assert_eq!(
            read.runs
                .iter()
                .map(|evidence| (evidence.run, evidence.steps.len()))
                .collect::<Vec<_>>(),
            vec![(run, 1)],
            "the running run and its running step"
        );
        read.runs[0].steps[0].last_stored_at
    };
    unstamped(1, 63).await;
    assert_eq!(
        last_stored().await,
        stamped,
        "seq 0 is still among the 64 highest: later unstamped rows do not hide it"
    );
    unstamped(64, 64).await;
    assert_eq!(
        last_stored().await,
        None,
        "64 later rows push seq 0 out of the window"
    );

    // The deadline: a whole number in `u32` at the step's position, else none, never an error.
    let snapshot = |phases: serde_json::Value| {
        let pool = db.pool.clone();
        async move {
            sqlx::query(
                "UPDATE run SET graph_snapshot = jsonb_set(graph_snapshot, '{phases}', $2) \
                 WHERE id = $1",
            )
            .bind(run.as_uuid())
            .bind(phases)
            .execute(&pool)
            .await
            .expect("plant the snapshot's phases");
        }
    };
    let deadline = || async { read(item).await.runs[0].steps[0].deadline_seconds };
    let phase = |deadline: serde_json::Value| {
        serde_json::json!([{ "position": 1, "deadline_seconds": 60 },
                           { "position": 0, "deadline_seconds": deadline }])
    };
    let cases = [
        (phase(serde_json::json!(600)), Some(600)),
        (phase(serde_json::json!(600.0)), Some(600)),
        (phase(serde_json::json!(0)), Some(0)),
        (phase(serde_json::json!(4_294_967_295_u64)), Some(u32::MAX)),
        (phase(serde_json::json!(4_294_967_296_u64)), None),
        (phase(serde_json::json!(1e20)), None),
        (phase(serde_json::json!(1.5)), None),
        (phase(serde_json::json!(-1)), None),
        (phase(serde_json::json!("600")), None),
        (phase(serde_json::Value::Null), None),
        (
            serde_json::json!([{ "position": 1, "deadline_seconds": 60 }]),
            None,
        ),
        (serde_json::json!("oops"), None),
        (
            serde_json::json!({ "position": 0, "deadline_seconds": 600 }),
            None,
        ),
        (
            serde_json::json!([[{ "position": 0, "deadline_seconds": 600 }]]),
            None,
        ),
        (
            serde_json::json!([{ "position": 0, "deadline_seconds": 1.5 },
                               { "position": 0, "deadline_seconds": 600 }]),
            None,
        ),
    ];
    for (phases, expected) in cases {
        let case = phases.to_string();
        snapshot(phases).await;
        assert_eq!(deadline().await, expected, "phases {case}");
    }
    for whole in [
        serde_json::json!("oops"),
        serde_json::json!([1, 2]),
        serde_json::Value::Null,
    ] {
        sqlx::query("UPDATE run SET graph_snapshot = $2 WHERE id = $1")
            .bind(run.as_uuid())
            .bind(&whole)
            .execute(&db.pool)
            .await
            .expect("plant the whole snapshot");
        assert_eq!(deadline().await, None, "snapshot {whole}");
    }

    db.drop_db().await;
}
