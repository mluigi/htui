//! The `postgres` topic of `auto_queue`.

use super::*;

// ---------------------------------------------------------------------------------------------
// The cases over Postgres
// ---------------------------------------------------------------------------------------------

async fn pg_runs(store: &PgStore, item: ItemId) -> Vec<RunSummary> {
    store.runs(item).await.expect("the read answers")
}

async fn pg_only_run(store: &PgStore, item: ItemId) -> RunSummary {
    let runs = pg_runs(store, item).await;
    assert_eq!(runs.len(), 1, "exactly one run of {item}: {runs:?}");
    runs.into_iter().next().expect("one run")
}

/// (pg-h) (h) over one database: two runtimes, each with its own pool, admit each item once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_runtimes_on_one_database_admit_each_item_once_pg() {
    let Some(db) = testkit::demo_db().await else {
        eprintln!("{}", testkit::SKIP);
        return;
    };
    seed(
        &db.store,
        db.store.agents().await.expect("the fixture's agents"),
        Repo::None,
    )
    .await;
    let other = testkit::fixture_box_store(&db.url).await;
    let parts = Parts::new();
    parts.open();
    let (x, y) = (
        mint_ana(&db.store, "x", 1).await,
        mint_ana(&db.store, "y", 0).await,
    );
    for item in [x, y] {
        db.store
            .queue_item(item, ids::BOX, None, ids::USER, Utc::now())
            .await
            .expect("the item queues");
    }
    db.store
        .open_batch(ids::BOX, ids::USER, Utc::now())
        .await
        .expect("the batch opens");
    let mut first: RunRuntime<PgStore, TestSink> = parts.runtime();
    let mut second: RunRuntime<PgStore, TestSink> = parts.runtime();
    first.sweep_with(&db.store, &TestSink::default());
    second.sweep_with(&other, &TestSink::default());
    settle(&mut first).await;
    settle(&mut second).await;
    for item in [x, y] {
        assert_eq!(pg_only_run(&db.store, item).await.mode, RunMode::Auto);
    }
    db.drop_db().await;
}

/// (pg-f) (f) over Postgres, reading the closed row: the batch closes with reason `drained`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_drained_batch_closes_drained_pg() {
    let Some(db) = testkit::demo_db().await else {
        eprintln!("{}", testkit::SKIP);
        return;
    };
    seed(
        &db.store,
        db.store.agents().await.expect("the fixture's agents"),
        Repo::None,
    )
    .await;
    let parts = Parts::new();
    parts.open();
    let item = mint_ana(&db.store, "drains", 0).await;
    db.store
        .queue_item(item, ids::BOX, None, ids::USER, Utc::now())
        .await
        .expect("the item queues");
    let batch = db
        .store
        .open_batch(ids::BOX, ids::USER, Utc::now())
        .await
        .expect("the batch opens")
        .id;
    let mut runtime: RunRuntime<PgStore, TestSink> = parts.runtime();
    runtime.sweep_with(&db.store, &TestSink::default());
    settle(&mut runtime).await;
    let run = pg_only_run(&db.store, item).await;
    assert_eq!(run.status, RunStatus::AwaitingApproval, "parked at verdict");

    db.store
        .finish_run(run.id, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("a parked run cancels");
    db.store
        .close_out(
            item,
            Resolution::Withdrawn,
            None,
            NewDocument {
                id: DocumentId::new(),
                item_id: item,
                kind: "summary".to_owned(),
                title: "withdrawn".to_owned(),
                body: "withdrawn".to_owned(),
                produced_by_step_id: None,
                created_by: ids::USER,
                created_at: Utc::now(),
            },
            &[],
        )
        .await
        .expect("an open item closes withdrawn");
    runtime.sweep_with(&db.store, &TestSink::default());
    settle(&mut runtime).await;

    let reason: Option<String> =
        sqlx::query_scalar("SELECT closed_reason FROM queue_batch WHERE id = $1")
            .bind(batch.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("the batch row is read");
    assert_eq!(reason.as_deref(), Some("drained"));
    db.drop_db().await;
}

/// (pg-g) (g1) over Postgres: the overlap serialises a manual and an auto run.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_and_auto_overlap_serialise_on_postgres() {
    let Some(db) = testkit::demo_db().await else {
        eprintln!("{}", testkit::SKIP);
        return;
    };
    seed(
        &db.store,
        db.store.agents().await.expect("the fixture's agents"),
        Repo::Primary,
    )
    .await;
    let parts = Parts::new();
    let sink = TestSink::default();
    let mut runtime: RunRuntime<PgStore, TestSink> = parts.runtime();
    let manual = mint_ana(&db.store, "manual", 0).await;
    let _ = runtime
        .serve_request(
            &db.store,
            &sink,
            1,
            start_run(manual),
            &LiveChats::default(),
        )
        .await;
    eventually("the manual run runs", || {
        has_run_at(&db.store, manual, RunStatus::Running)
    })
    .await;

    let auto = mint_ana(&db.store, "auto", 0).await;
    db.store
        .queue_item(auto, ids::BOX, None, ids::USER, Utc::now())
        .await
        .expect("the item queues");
    db.store
        .open_batch(ids::BOX, ids::USER, Utc::now())
        .await
        .expect("the batch opens");
    runtime.sweep_with(&db.store, &sink);
    eventually("the auto run exists", || async {
        !pg_runs(&db.store, auto).await.is_empty()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let waiting = pg_only_run(&db.store, auto).await;
    assert_eq!(
        waiting.status,
        RunStatus::Queued,
        "the claim refused it (Overlaps)"
    );

    parts.open();
    settle(&mut runtime).await;
    let manual_run = pg_only_run(&db.store, manual).await;
    assert_eq!(manual_run.status, RunStatus::AwaitingApproval);
    assert_eq!(
        pg_only_run(&db.store, auto).await.status,
        RunStatus::Queued,
        "the parked manual run still holds the scope"
    );

    db.store
        .finish_run(manual_run.id, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("a parked run cancels");
    runtime.sweep_with(&db.store, &sink);
    settle(&mut runtime).await;
    assert_eq!(
        pg_only_run(&db.store, auto).await.status,
        RunStatus::AwaitingApproval,
        "claimed once the manual run ended"
    );
    match sink.reply(1).await {
        RunReply::Orch(OrchReply::Done(_)) => {}
        other => panic!("the manual StartRun walked, not {other:?}"),
    }
    db.drop_db().await;
}

/// (pg-overshoot) MOD-12 M2 D6, D7 (PRD metric "batch spend overshoot", the Pg half over
/// `SUM(run_step.usage)`; review R1 L5): the runtime's walk over Postgres, mirroring `htui-orch`'s
/// `a_batch_run_session_is_capped_at_the_batch_remainder`. A batch cap of 1 000 is planted
/// **before** admission, so the snapshot freezes it, and every session reports 600 micros.
/// `research` spends 600; `verdict` (ungated here, so the breach fails the step rather than
/// parking it) is handed the 400 left, spends 600 and is cut, its failure naming the batch. The
/// batch's Postgres sum is 1 200: past the cap by the one attempt that was in flight, no more. The
/// retry meets the walk's batch rule and no second `verdict` attempt is written. With nothing
/// admissible and no run of its own live, the batch then closes `drained` (MOD-12 M3 D4, review
/// L4), so an entry queued after it is not admitted until a resume. Only batch-term behaviour is
/// asserted: no `per_token_cap_run` is planted, so the run term is unbounded throughout.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_batch_overshoots_its_cap_by_at_most_one_attempt_pg() {
    const COST: i64 = 600;
    const CAP: i64 = 1_000;
    let Some(db) = testkit::demo_db().await else {
        eprintln!("{}", testkit::SKIP);
        return;
    };
    seed(
        &db.store,
        db.store.agents().await.expect("the fixture's agents"),
        Repo::None,
    )
    .await;
    // `verdict` is a hard gate in the demo graph, which would park the cut attempt for a human;
    // ungated, the cut fails it and the walk tries again, as in the Mem case.
    sqlx::query(
        "UPDATE step_graph_phase SET gate = 'never', gate_hard = false WHERE name = 'verdict'",
    )
    .execute(&db.pool)
    .await
    .expect("verdict is ungated");
    let target = QueueTarget::Project(ids::PROJECT_HTUI);
    let token = db
        .store
        .queue_setting(target, QueueSetting::PerTokenCapBatch)
        .await
        .expect("the read answers")
        .expect("the project exists")
        .token;
    let planted = db
        .store
        .set_queue_setting(target, QueueSetting::PerTokenCapBatch, json!(CAP), token)
        .await
        .expect("the cap write answers");
    assert!(
        matches!(planted, CasOutcome::Applied(_)),
        "the cap lands: {planted:?}"
    );

    let parts = Parts::costing(COST);
    parts.open();
    let a1 = mint_ana(&db.store, "a1", 0).await;
    db.store
        .queue_item(a1, ids::BOX, None, ids::USER, Utc::now())
        .await
        .expect("the item queues");
    let batch = db
        .store
        .open_batch(ids::BOX, ids::USER, Utc::now())
        .await
        .expect("the batch opens")
        .id;
    let mut runtime: RunRuntime<PgStore, TestSink> = parts.runtime();
    runtime.sweep_with(&db.store, &TestSink::default());
    settle(&mut runtime).await;

    let run = pg_only_run(&db.store, a1).await;
    assert_eq!(run.mode, RunMode::Auto);
    let steps = db.store.run_steps(run.id).await.expect("the read answers");
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.phase_name.as_str(), step.attempt, step.status))
            .collect::<Vec<_>>(),
        [
            // MOD-164 D11: the failed run ends with its capture row, skipped (no light model).
            ("capture", 1, StepStatus::Done),
            ("research", 1, StepStatus::Done),
            ("verdict", 1, StepStatus::Failed)
        ],
        "the recorder cut verdict, and no second verdict attempt was written"
    );
    // The recorder's own cut (`cap_exceeded`, then `done: cancelled`); its wording is not pinned
    // here. That the batch's remainder was the binding term is the failure's `(batch …)` below.
    let codes: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT payload->'code' FROM session_event WHERE run_step_id = $1 AND kind = 'error'",
    )
    .bind(
        steps
            .iter()
            .find(|step| step.phase_name == "verdict")
            .expect("verdict ran")
            .id
            .as_uuid(),
    )
    .fetch_all(&db.pool)
    .await
    .expect("the events read");
    assert_eq!(codes, [json!("cap_exceeded")], "the recorder cut verdict");
    let notes: Vec<String> = sqlx::query_scalar("SELECT body FROM item_note WHERE item_id = $1")
        .bind(a1.as_uuid())
        .fetch_all(&db.pool)
        .await
        .expect("the notes read");
    assert!(
        notes.iter().any(|note| note.contains(&format!(
            "step `verdict` attempt 1: cap breached (batch {batch})"
        ))),
        "the failure names the batch: {notes:?}"
    );
    assert!(
        notes
            .iter()
            .any(|note| note.contains("batch cap reached (1200 of 1000 micros)")),
        "the retry met the walk's batch rule: {notes:?}"
    );
    assert_eq!(
        db.store
            .run(run.id)
            .await
            .expect("read")
            .map(|run| run.status),
        Some(RunStatus::Failed),
        "the refused retry ends the run"
    );

    let spent = db
        .store
        .batch_spend(batch)
        .await
        .expect("the Postgres sum answers")
        .expect("the batch has a spend");
    assert_eq!(spent, 2 * COST, "Σ run_step.usage over the batch");
    assert!(
        spent > CAP && spent - CAP <= COST,
        "the overshoot ({}) is at most the one attempt in flight ({COST})",
        spent - CAP
    );

    // L4: the refused retry left A1 `blocked`, so nothing is ready; with the cut run ended, the
    // overshot batch closed `drained`. How it stalled is not pinned.
    let closed: Option<String> =
        sqlx::query_scalar("SELECT closed_reason FROM queue_batch WHERE id = $1")
            .bind(batch.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("the batch row is read");
    assert_eq!(
        closed.as_deref(),
        Some("drained"),
        "the overshot batch closed drained"
    );
    assert_eq!(
        db.store
            .open_batch_of(ids::BOX)
            .await
            .expect("the read answers")
            .map(|open| open.id),
        None,
        "no batch is open after the drain"
    );

    let a2 = mint_ana(&db.store, "a2", 1).await;
    db.store
        .queue_item(a2, ids::BOX, None, ids::USER, Utc::now())
        .await
        .expect("the item queues");
    runtime.sweep_with(&db.store, &TestSink::default());
    settle(&mut runtime).await;
    assert!(
        pg_runs(&db.store, a2).await.is_empty(),
        "no batch is open, so a later entry waits for a resume"
    );
    assert_eq!(
        db.store.batch_spend(batch).await.expect("read"),
        Some(spent),
        "nothing was spent after the cut"
    );
    db.drop_db().await;
}
