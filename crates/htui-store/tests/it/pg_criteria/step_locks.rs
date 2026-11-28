//! The `step_locks` topic of `pg_criteria`.

use super::*;

/// MOD-11 plan D13, R-12: `write_step_document` and `park_step` take their locks in one order,
/// step → run → item, so a step's document racing its own park never deadlocks (`40P01`).
///
/// `park_step` locks the step and its run `FOR UPDATE` (and, since MOD-144, writes no item); the
/// document write locks the step and its run `FOR SHARE`, locks the item `FOR UPDATE` and inserts
/// a row whose foreign key takes `FOR KEY SHARE` on the step. Fifty rounds, each on a fresh
/// running step of
/// one leased run, with the two writes on two independent pools (`admission_is_serialised_by_the_box_row_lock`'s
/// reason). Both always land — a park does not release the lease, so the fence still holds after
/// it — and every round ends in the one state both orders reach: the step and the run parked,
/// the item left `open` (its `needs you` is the run's), and the document stored under the step.
#[tokio::test(flavor = "multi_thread")]
async fn a_step_document_racing_a_park_never_deadlocks() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let item = ids::HTUI_ANA_2;
    let owner = uuid::Uuid::now_v7();
    let fence = StepFence::Lease(owner);
    let run = db
        .store
        .create_run(race_run(item))
        .await
        .expect("queue a graph run")
        .id;
    assert_eq!(
        db.store
            .claim_run(run, ids::BOX, owner, Utc::now(), TimeDelta::minutes(30))
            .await
            .expect("claim the run"),
        Claim::Admitted,
        "the owner leases the run"
    );
    let parker = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let writer = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("third pool")
        .store;

    for round in 0..50 {
        let step = db
            .store
            .create_step(htui_core::model::NewRunStep {
                id: StepId::new(),
                run_id: run,
                position: round,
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
            .expect("create the round's step")
            .id;
        assert!(
            db.store
                .transition_step(
                    step,
                    htui_core::model::StepStatus::Pending,
                    htui_core::model::StepStatus::Running,
                    Utc::now(),
                )
                .await
                .expect("start the step"),
            "round {round}: the step starts"
        );
        let document = htui_core::model::NewDocument {
            id: htui_core::model::DocumentId::new(),
            item_id: item,
            kind: "judge".to_owned(),
            title: format!("round {round}"),
            body: String::new(),
            produced_by_step_id: Some(step),
            created_by: ids::USER,
            created_at: Utc::now(),
        };
        let id = document.id;

        let (parked, written) = tokio::join!(
            parker.park_step(fence, step),
            writer.write_step_document(fence, document),
        );
        for (what, outcome) in [
            ("park", parked.as_ref().map(|_| ())),
            ("document", written.as_ref().map(|_| ())),
        ] {
            if let Err(error) = outcome {
                assert!(
                    !error.to_string().contains("deadlock"),
                    "round {round}: the {what} deadlocked: {error}"
                );
                panic!("round {round}: the {what} must not fail, got {error}");
            }
        }
        assert_eq!(
            parked.expect("checked above"),
            htui_core::store::ParkOutcome::Parked,
            "round {round}: the park lands whichever write commits first"
        );
        assert_eq!(
            written.expect("checked above").produced_by_step_id,
            Some(step),
            "round {round}: the document lands under the step, before or after the park"
        );

        let stored = db
            .store
            .document(id)
            .await
            .expect("read the document back")
            .map(|row| row.produced_by_step_id);
        let step_status = db
            .store
            .run_steps(run)
            .await
            .expect("read the steps")
            .into_iter()
            .find(|row| row.id == step)
            .map(|row| row.status);
        let run_status = db
            .store
            .run(run)
            .await
            .expect("read the run")
            .map(|r| r.status);
        let item_status = db
            .store
            .item(item)
            .await
            .expect("read the item")
            .map(|i| i.status);
        assert_eq!(
            (stored, step_status, run_status, item_status),
            (
                Some(Some(step)),
                Some(htui_core::model::StepStatus::AwaitingApproval),
                Some(RunStatus::AwaitingApproval),
                Some(Status::Open),
            ),
            "round {round}: either order ends with the document stored and everything parked"
        );

        // The next round races a running step of a running run again.
        assert!(
            db.store
                .transition_run(
                    run,
                    RunStatus::AwaitingApproval,
                    RunStatus::Running,
                    Utc::now()
                )
                .await
                .expect("resume the run"),
            "round {round}: the run resumes"
        );
    }

    db.drop_db().await;
}

/// MOD-77: one repo of the fixture's `htui` project, for the tree and commit writers.
async fn mod_77_repo(db: &common::TestDb) -> RepoId {
    db.store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "mod-77".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("create the repo")
        .id
}

/// MOD-77: the shared body of [`assert_takes_the_step_first`] and
/// [`assert_locks_the_step_for_update_up_front`].
///
/// A raw transaction runs `hold` (bound to `step`), `write` is spawned, and once a backend of this
/// database waits on a lock the holder owns, the holder runs `probe` (a `NOWAIT` statement bound
/// to `probe_id`). The holder then rolls back and `write` is joined **before** the caller asserts,
/// so a red run never leaves the writer hanging on a dropped transaction. Answers the probe's
/// outcome (`Err` carries its SQLSTATE) and `write`'s answer.
async fn probe_while_the_write_waits<T: Send + 'static>(
    db: &common::TestDb,
    step: StepId,
    hold: &'static str,
    probe: &'static str,
    probe_id: uuid::Uuid,
    write: impl Future<Output = T> + Send + 'static,
) -> (Result<(), Option<String>>, T) {
    let mut holder = db.pool.begin().await.expect("begin the holder");
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .expect("read the holder's pid");
    sqlx::query(hold)
        .bind(step.as_uuid())
        .fetch_one(&mut *holder)
        .await
        .expect("the holder locks the step");

    let handle = tokio::spawn(write);
    let started = std::time::Instant::now();
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
              WHERE datname = current_database() AND wait_event_type = 'Lock' \
                AND $1 = ANY(pg_blocking_pids(pid))",
        )
        .bind(holder_pid)
        .fetch_one(&db.pool)
        .await
        .expect("read pg_stat_activity");
        if waiting > 0 {
            break;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "the write never waited on the held step"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        !handle.is_finished(),
        "the write answered while the step was held"
    );

    let probed = sqlx::query(probe)
        .bind(probe_id)
        .fetch_one(&mut *holder)
        .await
        .map(|_| ())
        .map_err(|error| {
            error
                .as_database_error()
                .and_then(|error| error.code())
                .map(std::borrow::Cow::into_owned)
        });
    holder.rollback().await.expect("roll back the holder");
    let answer = tokio::time::timeout(std::time::Duration::from_secs(10), handle)
        .await
        .expect("the write lands once the step is free")
        .expect("the write task must not panic");
    (probed, answer)
}

/// MOD-77 plan D6: `write` must wait on a held step while holding **nothing** on its run.
///
/// A raw transaction takes the step `FOR UPDATE`, the first half of a `park_step`. `write` is
/// spawned, and once a backend of this database waits on a lock the holder owns, the holder asks
/// for the run `FOR UPDATE NOWAIT`, the second half of the park. If `write` held the run while it
/// waited, that is `55P03`, and a real park would have closed a cycle with it (`40P01`). The
/// holder then rolls back and `write`'s answer is returned for the caller's own assertion.
async fn assert_takes_the_step_first<T: Send + 'static>(
    db: &common::TestDb,
    run: RunId,
    step: StepId,
    write: impl Future<Output = T> + Send + 'static,
) -> T {
    let (nowait, answer) = probe_while_the_write_waits(
        db,
        step,
        "SELECT 1 FROM run_step WHERE id = $1 FOR UPDATE",
        "SELECT 1 FROM run WHERE id = $1 FOR UPDATE NOWAIT",
        run.as_uuid(),
        write,
    )
    .await;
    if let Err(code) = nowait {
        panic!(
            "the write held the run while it waited on the step (SQLSTATE {code:?}); a park \
             holding this step would deadlock against it"
        );
    }
    answer
}

/// MOD-77 plan D1/D2/D5: `write`, which goes on to `UPDATE run_step`, must take the step's update
/// lock **up front**, never a share lock upgraded later in its transaction.
///
/// A raw transaction share-locks the step. A writer asking for `FOR NO KEY UPDATE` up front
/// queues behind it holding nothing on the step; a writer that share-locked the step first (which
/// the holder's `FOR SHARE` admits) and then reached its `UPDATE` waits there **holding** that
/// share lock. The holder then upgrades its own lock `FOR NO KEY UPDATE NOWAIT`: a queued waiter
/// does not stop that, a second share holder does (`55P03`, both probed on PG 16). Two such
/// writers of one step would each hold a share lock and wait for the other's to go: `40P01`. The
/// holder then rolls back and `write`'s answer is returned for the caller's own assertion.
async fn assert_locks_the_step_for_update_up_front<T: Send + 'static>(
    db: &common::TestDb,
    step: StepId,
    write: impl Future<Output = T> + Send + 'static,
) -> T {
    let (nowait, answer) = probe_while_the_write_waits(
        db,
        step,
        "SELECT 1 FROM run_step WHERE id = $1 FOR SHARE",
        "SELECT 1 FROM run_step WHERE id = $1 FOR NO KEY UPDATE NOWAIT",
        step.as_uuid(),
        write,
    )
    .await;
    if let Err(code) = nowait {
        panic!(
            "the write held a share lock on the step while it waited to update it (SQLSTATE \
             {code:?}); two such writers of one step would deadlock"
        );
    }
    answer
}

/// MOD-77 plan D3: `append_events` waits on a held step holding nothing on its run, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn append_events_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let row = SessionEvent {
        run_step_id: step,
        seq: 0,
        turn: 0,
        kind: EventKind::AssistantText,
        role: EventRole::Agent,
        tool_call_id: None,
        payload: serde_json::json!({ "text": "MOD-77" }),
        raw: None,
        at: Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
    };
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        store.append_events(StepFence::Lease(owner), &[row]).await
    })
    .await;
    assert_eq!(answer.expect("the append lands"), 1, "one row appended");

    db.drop_db().await;
}

/// MOD-77 plan D2: `set_step_usage` waits on a held step holding nothing on its run, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn set_step_usage_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        store
            .set_step_usage(
                StepFence::Lease(owner),
                step,
                serde_json::json!({ "input_tokens": 1 }),
                None,
            )
            .await
    })
    .await;
    answer.expect("the usage write lands");

    db.drop_db().await;
}

/// MOD-77 plan D2: `set_step_prompt` waits on a held step holding nothing on its run, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn set_step_prompt_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        let trim = serde_json::json!({});
        store
            .set_step_prompt(StepFence::Lease(owner), step, "sha256:mod-77", &trim)
            .await
    })
    .await;
    answer.expect("the prompt write lands");

    db.drop_db().await;
}

/// MOD-77 plan D2: `finish_step` waits on a held step holding nothing on its run, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn finish_step_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let outcome = StepOutcome {
        exit_code: None,
        usage: None,
        trim_record: None,
        verify_outcome: None,
        verify_exit_code: Some(0),
        finished_at: Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
    };
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        store
            .finish_step(StepFence::Lease(owner), step, outcome)
            .await
    })
    .await;
    answer.expect("the settle lands");

    db.drop_db().await;
}

/// MOD-77 plan D2: `pass_step` waits on a held step holding nothing on its run, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn pass_step_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        store
            .pass_step(StepFence::Lease(owner), step, None, Utc::now())
            .await
    })
    .await;
    assert!(answer.expect("the pass lands"), "the running step passes");

    db.drop_db().await;
}

/// MOD-138 M2: a leased running step passed to `done`, so `record_branch` has a step to decide.
async fn leased_done_step(db: &common::TestDb) -> (RunId, StepId, uuid::Uuid) {
    let (run, step, owner) = leased_running_step(db).await;
    assert!(
        db.store
            .pass_step(StepFence::Lease(owner), step, None, Utc::now())
            .await
            .expect("pass the step"),
        "the running step passes to done"
    );
    (run, step, owner)
}

/// The step's stored `branch`, read past the store.
async fn stored_branch(db: &common::TestDb, step: StepId) -> Option<serde_json::Value> {
    sqlx::query_scalar("SELECT branch FROM run_step WHERE id = $1")
        .bind(step.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the branch")
}

/// MOD-138 M2 D5: `record_branch` (MOD-77's order, as `pass_step`) waits on a held step holding
/// nothing on its run, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn record_branch_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_done_step(&db).await;
    let store = db.store.clone();
    let decision = serde_json::json!({"deploy": true, "docs": false});
    let written = decision.clone();
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        store
            .record_branch(StepFence::Lease(owner), step, &written)
            .await
    })
    .await;
    assert!(answer.expect("the decision lands"), "the done step decides");
    assert_eq!(stored_branch(&db, step).await, Some(decision));

    db.drop_db().await;
}

/// MOD-77 plan D1: `upsert_step_tree` waits on a held step holding nothing on its run, then lands
/// and writes the primary's `isolation_path`.
#[tokio::test(flavor = "multi_thread")]
async fn upsert_step_tree_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let repo_id = mod_77_repo(&db).await;
    let store = db.store.clone();
    let tree = RunStepTree {
        run_step_id: step,
        repo_id,
        mode: Isolation::Worktree,
        path: "/srv/trees/mod-77".to_owned(),
        base_ref: "main".to_owned(),
        dirty: false,
        files_changed: None,
    };
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        store
            .upsert_step_tree(StepFence::Lease(owner), step, &[tree])
            .await
    })
    .await;
    answer.expect("the tree write lands");
    let path: Option<String> =
        sqlx::query_scalar("SELECT isolation_path FROM run_step WHERE id = $1")
            .bind(step.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the isolation path");
    assert_eq!(
        path.as_deref(),
        Some("/srv/trees/mod-77"),
        "the primary's tree is the step's isolation path"
    );

    db.drop_db().await;
}

/// MOD-125 D7 (blueprint F5): `stop_run` is the first writer that updates a run **and** its
/// steps, so it takes MOD-77's step → run order: it waits on a held running step holding nothing
/// on the run (a park holding the step then takes the run without `40P01`), then lands and stops
/// both.
#[tokio::test(flavor = "multi_thread")]
async fn stop_run_takes_the_steps_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let answer =
        assert_takes_the_step_first(
            &db,
            run,
            step,
            async move { store.stop_run(run, owner).await },
        )
        .await;
    assert!(
        answer.expect("the stop lands"),
        "the owner's running run stops"
    );
    let (run_status, step_status): (String, String) = sqlx::query_as(
        "SELECT r.status, s.status FROM run r JOIN run_step s ON s.run_id = r.id WHERE s.id = $1",
    )
    .bind(step.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("read the statuses");
    assert_eq!(
        (run_status.as_str(), step_status.as_str()),
        ("stopped", "stopped"),
        "the run and its running step are stopped together"
    );

    db.drop_db().await;
}

/// MOD-77 plan D1: `record_commits` waits on a held step holding nothing on its run, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn record_commits_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let repo_id = mod_77_repo(&db).await;
    let store = db.store.clone();
    let commit = RunStepCommit {
        run_step_id: step,
        repo_id,
        before_hash: "a".repeat(40),
        after_hash: None,
    };
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        store
            .record_commits(StepFence::Lease(owner), step, &[commit])
            .await
    })
    .await;
    answer.expect("the commit write lands");

    db.drop_db().await;
}

/// MOD-77 plan D4: `open_permission` waits on a held step holding nothing on its run, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn open_permission_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let id = PermissionId::new();
    let open = OpenPermission {
        id,
        run_id: run,
        run_step_id: step,
        session: RelaySessionId::new(),
        request_id: "r1".to_owned(),
        tool_call_id: None,
        summary: None,
        options: relay_options(),
        owner,
    };
    let answer =
        assert_takes_the_step_first(
            &db,
            run,
            step,
            async move { store.open_permission(open).await },
        )
        .await;
    assert_eq!(answer.expect("the permission opens"), id, "the row is ours");

    db.drop_db().await;
}

/// MOD-77 plan D5: `finish_chat_run` waits on a held step holding nothing on its run, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn finish_chat_run_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        None,
    );
    db.store
        .start_chat_run(&chat)
        .await
        .expect("start the chat");
    let (run, step) = (chat.run_id, chat.step_id);
    let store = db.store.clone();
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        store
            .finish_chat_run(run, step, RunStatus::Done, Utc::now())
            .await
    })
    .await;
    answer.expect("the close lands");
    assert_eq!(
        db.store.run(run).await.expect("read the run").map(|r| (
            r.status,
            r.target_id,
            r.target_source
        )),
        Some((RunStatus::Done, None, None)),
        "the chat run is closed, and records no target (MOD-130 M2 D17)"
    );

    db.drop_db().await;
}

/// MOD-77 plan D2: `set_step_usage` takes the step's update lock up front, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn set_step_usage_locks_the_step_for_update_up_front() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (_, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let answer = assert_locks_the_step_for_update_up_front(&db, step, async move {
        store
            .set_step_usage(
                StepFence::Lease(owner),
                step,
                serde_json::json!({ "input_tokens": 1 }),
                None,
            )
            .await
    })
    .await;
    answer.expect("the usage write lands");

    db.drop_db().await;
}

/// MOD-77 plan D2: `set_step_prompt` takes the step's update lock up front, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn set_step_prompt_locks_the_step_for_update_up_front() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (_, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let answer = assert_locks_the_step_for_update_up_front(&db, step, async move {
        let trim = serde_json::json!({});
        store
            .set_step_prompt(StepFence::Lease(owner), step, "sha256:mod-77", &trim)
            .await
    })
    .await;
    answer.expect("the prompt write lands");

    db.drop_db().await;
}

/// MOD-77 plan D2: `finish_step` takes the step's update lock up front, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn finish_step_locks_the_step_for_update_up_front() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (_, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let outcome = StepOutcome {
        exit_code: None,
        usage: None,
        trim_record: None,
        verify_outcome: None,
        verify_exit_code: Some(0),
        finished_at: Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
    };
    let answer = assert_locks_the_step_for_update_up_front(&db, step, async move {
        store
            .finish_step(StepFence::Lease(owner), step, outcome)
            .await
    })
    .await;
    answer.expect("the settle lands");

    db.drop_db().await;
}

/// MOD-77 plan D2: `pass_step` takes the step's update lock up front, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn pass_step_locks_the_step_for_update_up_front() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (_, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let answer = assert_locks_the_step_for_update_up_front(&db, step, async move {
        store
            .pass_step(StepFence::Lease(owner), step, None, Utc::now())
            .await
    })
    .await;
    assert!(answer.expect("the pass lands"), "the running step passes");

    db.drop_db().await;
}

/// MOD-139 M2 D9: an admission of one part (at position 50, `implement/api`) under `planner`,
/// a `New` revision 0 with an empty `base_refs` (an empty repo scope's).
fn one_part_admission(run: RunId, planner: StepId) -> htui_core::model::PlanAdmission {
    use htui_core::model::{
        NewRunPlan, NewRunStep, PlanAdmission, PlanScope, PlanToAdmit, RunPlanId,
    };
    PlanAdmission {
        run_id: run,
        planner_step_id: planner,
        plan: PlanToAdmit::New(NewRunPlan {
            id: RunPlanId::new(),
            run_id: run,
            revision: 0,
            planner_step_id: planner,
            scope: PlanScope::Parts,
            base_position: 50,
            body: serde_json::json!({"scope": "parts", "parts": [{"key": "api"}]}),
            digest: "sha256:criteria".to_owned(),
        }),
        base_refs: serde_json::json!({}),
        parts: vec![NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: 50,
            attempt: 1,
            fanout_index: 0,
            phase_name: "implement/api".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: None,
            role: StepRole::Part,
            parent_step_id: Some(planner),
            node_key: Some("implement/api".to_owned()),
        }],
        at: Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
    }
}

/// The admission landed: the plan is admitted and the planner reads `done`.
async fn assert_admitted(
    db: &common::TestDb,
    run: RunId,
    planner: StepId,
    answer: htui_core::store::Result<htui_core::model::RunPlan>,
) {
    assert_eq!(
        answer.expect("the admission lands").status,
        htui_core::model::PlanStatus::Admitted,
        "the plan is admitted"
    );
    let status = db
        .store
        .run_steps(run)
        .await
        .expect("read the steps")
        .into_iter()
        .find(|row| row.id == planner)
        .expect("the planner is listed")
        .status;
    assert_eq!(
        status,
        htui_core::model::StepStatus::Done,
        "the planner is done"
    );
}

/// MOD-139 M2 D9 (blueprint §1.5): `admit_plan` waits on a held planner holding nothing on its
/// run (its first statement locks the planner alone), then lands.
#[tokio::test(flavor = "multi_thread")]
async fn admit_plan_takes_the_step_first() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let admission = one_part_admission(run, step);
    let answer = assert_takes_the_step_first(&db, run, step, async move {
        store.admit_plan(StepFence::Lease(owner), admission).await
    })
    .await;
    assert_admitted(&db, run, step, answer).await;

    db.drop_db().await;
}

/// MOD-139 M2 D9 (blueprint §1.5): `admit_plan` takes the planner's update lock up front (it
/// moves the planner to `done` later in the transaction), then lands.
#[tokio::test(flavor = "multi_thread")]
async fn admit_plan_locks_the_step_for_update_up_front() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner) = leased_running_step(&db).await;
    let store = db.store.clone();
    let admission = one_part_admission(run, step);
    let answer = assert_locks_the_step_for_update_up_front(&db, step, async move {
        store.admit_plan(StepFence::Lease(owner), admission).await
    })
    .await;
    assert_admitted(&db, run, step, answer).await;

    db.drop_db().await;
}

/// MOD-138 M2 D5: `record_branch` takes the step's update lock up front (its locking CTE's
/// `FOR NO KEY UPDATE OF s`), then lands.
#[tokio::test(flavor = "multi_thread")]
async fn record_branch_locks_the_step_for_update_up_front() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (_, step, owner) = leased_done_step(&db).await;
    let store = db.store.clone();
    let decision = serde_json::json!({"deploy": false});
    let written = decision.clone();
    let answer = assert_locks_the_step_for_update_up_front(&db, step, async move {
        store
            .record_branch(StepFence::Lease(owner), step, &written)
            .await
    })
    .await;
    assert!(answer.expect("the decision lands"), "the done step decides");
    assert_eq!(stored_branch(&db, step).await, Some(decision));

    db.drop_db().await;
}

/// MOD-77 plan D1: `upsert_step_tree` with a one-row batch, so its `isolation_path` update runs,
/// takes the step's update lock up front (`StepLock::Update`), then lands.
#[tokio::test(flavor = "multi_thread")]
async fn upsert_step_tree_locks_the_step_for_update_up_front() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (_, step, owner) = leased_running_step(&db).await;
    let repo_id = mod_77_repo(&db).await;
    let store = db.store.clone();
    let tree = RunStepTree {
        run_step_id: step,
        repo_id,
        mode: Isolation::Worktree,
        path: "/srv/trees/mod-77".to_owned(),
        base_ref: "main".to_owned(),
        dirty: false,
        files_changed: None,
    };
    let answer = assert_locks_the_step_for_update_up_front(&db, step, async move {
        store
            .upsert_step_tree(StepFence::Lease(owner), step, &[tree])
            .await
    })
    .await;
    answer.expect("the tree write lands");
    let path: Option<String> =
        sqlx::query_scalar("SELECT isolation_path FROM run_step WHERE id = $1")
            .bind(step.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the isolation path");
    assert_eq!(
        path.as_deref(),
        Some("/srv/trees/mod-77"),
        "the primary's tree is the step's isolation path"
    );

    db.drop_db().await;
}

/// MOD-77 plan D5: `finish_chat_run` takes the step's update lock up front, then lands.
#[tokio::test(flavor = "multi_thread")]
async fn finish_chat_run_locks_the_step_for_update_up_front() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        None,
    );
    db.store
        .start_chat_run(&chat)
        .await
        .expect("start the chat");
    let (run, step) = (chat.run_id, chat.step_id);
    let store = db.store.clone();
    let answer = assert_locks_the_step_for_update_up_front(&db, step, async move {
        store
            .finish_chat_run(run, step, RunStatus::Done, Utc::now())
            .await
    })
    .await;
    answer.expect("the close lands");
    assert_eq!(
        db.store
            .run(run)
            .await
            .expect("read the run")
            .map(|r| r.status),
        Some(RunStatus::Done),
        "the chat run is closed"
    );

    db.drop_db().await;
}
