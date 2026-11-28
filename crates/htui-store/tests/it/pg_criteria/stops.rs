//! The `stops` topic of `pg_criteria`.

use super::*;

/// MOD-125 M2 D9, DV-1: `delete_workspace` locks no `workspace_stop` row; a member run stopped
/// after the delete's snapshot conflicts with the `ON DELETE SET NULL` cascade, the `40001`
/// retries the attempt, and the recount refuses. A raw transaction stops the run uncommitted; the
/// delete counts it `running` (no stop record), reaches the cascade and waits on the run; the
/// holder commits; the delete answers the stopped-run refusal (never a `40P01`) and the
/// workspace stays.
#[tokio::test(flavor = "multi_thread")]
async fn delete_workspace_recounts_a_run_stopped_under_it() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let workspace = db
        .store
        .create_workspace(NewWorkspace {
            id: WorkspaceId::new(),
            slug: "recount".to_owned(),
            name: "Recount".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the workspace is created")
        .id;
    let run = db
        .store
        .create_run(NewRun {
            workspace_id: Some(workspace),
            ..race_run(ids::HTUI_ANA_2)
        })
        .await
        .expect("queue a member run of the workspace")
        .id;
    assert_eq!(
        db.store
            .claim_run(
                run,
                ids::BOX,
                uuid::Uuid::now_v7(),
                Utc::now(),
                TimeDelta::minutes(5)
            )
            .await
            .expect("claim the run"),
        Claim::Admitted,
        "the member run is running"
    );

    let mut holder = db.pool.begin().await.expect("begin holder");
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .expect("read holder's pid");
    sqlx::query("UPDATE run SET status = 'stopped', lease_owner = NULL WHERE id = $1")
        .bind(run.as_uuid())
        .execute(&mut *holder)
        .await
        .expect("the holder stops the run, uncommitted");

    let store = db.store.clone();
    let delete = tokio::spawn(async move { store.delete_workspace(workspace).await });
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
            "the delete never reached the cascade on the held run"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        !delete.is_finished(),
        "the delete answered while the run was held"
    );
    holder.commit().await.expect("the holder commits the stop");

    let answer = tokio::time::timeout(std::time::Duration::from_secs(5), delete)
        .await
        .expect("the delete answers within 5 s")
        .expect("the delete task joins");
    assert_eq!(
        answer,
        Err(htui_core::store::StoreError::Constraint(
            workspace_has_stopped_run("recount", 1)
        )),
        "the retried attempt recounts and refuses the stopped run"
    );
    assert!(
        db.store
            .workspace(workspace)
            .await
            .expect("read the workspace")
            .is_some(),
        "the workspace stays"
    );

    db.drop_db().await;
}

/// MOD-125 M2 R1: waits until a session is blocked on a lock `holder_pid` holds, so a test knows
/// the racing writer reached the held row before the holder commits.
async fn wait_blocked_on(db: &common::TestDb, holder_pid: i32, what: &str) {
    let started = std::time::Instant::now();
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
              WHERE datname = current_database() AND wait_event_type = 'Lock'
                AND $1 = ANY(pg_blocking_pids(pid))",
        )
        .bind(holder_pid)
        .fetch_one(&db.pool)
        .await
        .expect("read pg_stat_activity");
        if waiting > 0 {
            return;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{what} never waited on the held run"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// MOD-125 M2 R1 (review M-1), reworked for M3 D6: a cancel requested while a stop of the run is
/// in flight waits on the stop's run lock (`request_cancel` reads the run `FOR SHARE`) and, once
/// the stop commits, writes its row on the `stopped` run, which the box's poll lists (the run
/// holds no lease) and `cancel_stopped_run` applies. A raw transaction holds the run as
/// `stop_run` does (`FOR NO KEY UPDATE`, then the move), uncommitted. MOD-125 M3 F2: the step's
/// open follow-up window closes when `cancel_stopped_run` applies the cancel. The pending
/// follow-up is refused with [`FOLLOW_UP_RUN_CANCELLED`] already by `request_cancel`'s insert;
/// `cancel_stopped_run`'s own refusal is pinned by
/// `a_direct_cancel_of_a_stopped_run_closes_its_window_and_refuses_its_follow_up`.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_racing_a_stop_waits_for_it_and_lands_for_the_box() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, _owner, _session) = follow_up_window(&db).await;
    let follow_up = follow_up_from(&db.store, step, "use the smaller fixture");
    let follow_up_id = follow_up.id;
    assert_eq!(
        db.store
            .request_follow_up(follow_up)
            .await
            .expect("the enqueue is answered"),
        FollowUpRequest::Queued(follow_up_id),
        "a follow-up is pending on the running step"
    );
    let mut holder = db.pool.begin().await.expect("begin holder");
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .expect("read the holder's pid");
    sqlx::query("SELECT 1 FROM run WHERE id = $1 FOR NO KEY UPDATE")
        .bind(run.as_uuid())
        .execute(&mut *holder)
        .await
        .expect("the holder locks the run as stop_run does");
    sqlx::query("UPDATE run SET status = 'stopped', lease_owner = NULL WHERE id = $1")
        .bind(run.as_uuid())
        .execute(&mut *holder)
        .await
        .expect("the holder stops the run, uncommitted");
    let store = db.store.clone();
    let cancel = tokio::spawn(async move { store.request_cancel(run, ids::USER, ids::BOX).await });
    wait_blocked_on(&db, holder_pid, "the cancel").await;
    assert!(
        !cancel.is_finished(),
        "the cancel answered while the stop was in flight"
    );
    holder.commit().await.expect("the holder commits the stop");
    let answer = tokio::time::timeout(std::time::Duration::from_secs(5), cancel)
        .await
        .expect("the cancel answers within 5 s")
        .expect("the cancel task joins");
    let Ok(CancelRequest::Inserted(row)) = answer else {
        panic!("the cancel lands on the stopped run, got {answer:?}");
    };
    let listed: Vec<RunCommandId> = db
        .store
        .pending_commands(uuid::Uuid::now_v7(), ids::BOX)
        .await
        .expect("read the box's commands")
        .into_iter()
        .map(|command| command.id)
        .collect();
    assert_eq!(listed, vec![row], "the box's poll lists it");
    assert!(
        db.store
            .cancel_stopped_run(run, Some(ids::BOX), Utc::now())
            .await
            .expect("apply the cancel"),
        "the box applies it"
    );
    let status: String = sqlx::query_scalar("SELECT status FROM run_command WHERE id = $1")
        .bind(row.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the cancel row");
    assert_eq!(status, "applied", "the cancel row is applied with the run");
    let (windows, open): (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE closed_at IS NULL) \
           FROM follow_up_window WHERE run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("read the run's follow-up windows");
    assert_eq!(
        (windows, open),
        (1, 0),
        "the cancel closes the run's follow-up window"
    );
    assert_eq!(
        follow_up_rows_of(&db.pool, step).await,
        vec![(
            "refused".to_owned(),
            Some(FOLLOW_UP_RUN_CANCELLED.to_owned()),
            true
        )],
        "the pending follow-up is refused as the run was cancelled, and keeps no text"
    );
    db.drop_db().await;
}

/// MOD-125 M3 F2: the direct cancel of a stopped run (no `request_cancel` first, so nothing has
/// refused the follow-up yet) closes the step's open follow-up window and refuses its pending
/// follow-up with [`FOLLOW_UP_RUN_CANCELLED`], in `cancel_stopped_run`'s own transaction. The
/// follow-up is queued while the step runs: once the run is stopped, `request_follow_up` needs a
/// running step and a live lease, so this is the only way one reaches the cancel unrefused.
#[tokio::test(flavor = "multi_thread")]
async fn a_direct_cancel_of_a_stopped_run_closes_its_window_and_refuses_its_follow_up() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, owner, _session) = follow_up_window(&db).await;
    let follow_up = follow_up_from(&db.store, step, "use the smaller fixture");
    let follow_up_id = follow_up.id;
    assert_eq!(
        db.store
            .request_follow_up(follow_up)
            .await
            .expect("the enqueue is answered"),
        FollowUpRequest::Queued(follow_up_id),
        "a follow-up is pending on the running step"
    );
    assert!(
        db.store.stop_run(run, owner).await.expect("stop the run"),
        "the poll stops the run"
    );
    assert_eq!(
        follow_up_rows_of(&db.pool, step).await,
        vec![("pending".to_owned(), None, false)],
        "the stop leaves the follow-up pending"
    );
    assert!(
        db.store
            .cancel_stopped_run(run, Some(ids::BOX), Utc::now())
            .await
            .expect("apply the cancel"),
        "the box cancels the stopped run directly"
    );
    let (windows, open): (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE closed_at IS NULL) \
           FROM follow_up_window WHERE run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("read the run's follow-up windows");
    assert_eq!(
        (windows, open),
        (1, 0),
        "the cancel closes the run's follow-up window"
    );
    assert_eq!(
        follow_up_rows_of(&db.pool, step).await,
        vec![(
            "refused".to_owned(),
            Some(FOLLOW_UP_RUN_CANCELLED.to_owned()),
            true
        )],
        "the cancel refuses the pending follow-up as the run was cancelled, and drops its text"
    );
    db.drop_db().await;
}

/// MOD-125 M3 D2: a stopped run of a stopped workspace, leased by nobody, for the resume races.
async fn stopped_in_a_stopped_workspace(db: &common::TestDb) -> RunId {
    let owner = uuid::Uuid::now_v7();
    let run = db
        .store
        .create_run(NewRun {
            workspace_id: Some(ids::WORKSPACE_PLATFORM),
            ..race_run(ids::HTUI_ANA_2)
        })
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
    db.store
        .stop_workspace(
            ids::WORKSPACE_PLATFORM,
            StopMode::Graceful,
            ids::USER,
            Utc::now(),
        )
        .await
        .expect("stop the workspace");
    assert!(
        db.store.stop_run(run, owner).await.expect("stop the run"),
        "the poll stops the run"
    );
    run
}

/// MOD-125 M3 D2, the race twin of a resume and a stop: `resume_run` reads the stop row `FOR
/// SHARE`, so a workspace resume (`DELETE`) in flight holds it until it ends. Rolled back, the
/// stop stands and the resume is refused; committed, the resume goes through.
#[tokio::test(flavor = "multi_thread")]
async fn a_resume_waits_for_a_workspace_resume_in_flight_and_reads_its_outcome() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let run = stopped_in_a_stopped_workspace(&db).await;
    let resumer = uuid::Uuid::now_v7();
    for commit in [false, true] {
        let mut holder = db.pool.begin().await.expect("begin holder");
        let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *holder)
            .await
            .expect("read the holder's pid");
        sqlx::query("DELETE FROM workspace_stop WHERE workspace_id = $1")
            .bind(ids::WORKSPACE_PLATFORM.as_uuid())
            .execute(&mut *holder)
            .await
            .expect("the holder resumes the workspace, uncommitted");
        let store = db.store.clone();
        let resume = tokio::spawn(async move {
            store
                .resume_run(run, ids::BOX, resumer, TimeDelta::minutes(5))
                .await
        });
        wait_blocked_on(&db, holder_pid, "the resume").await;
        assert!(
            !resume.is_finished(),
            "the resume answered while the workspace resume was in flight"
        );
        if commit {
            holder.commit().await.expect("the holder commits");
        } else {
            holder.rollback().await.expect("the holder rolls back");
        }
        let answer = tokio::time::timeout(std::time::Duration::from_secs(5), resume)
            .await
            .expect("the resume answers within 5 s")
            .expect("the resume task joins")
            .expect("the resume reads");
        assert_eq!(
            answer, commit,
            "the resume follows the workspace resume's outcome (committed: {commit})"
        );
        let status = db
            .store
            .run(run)
            .await
            .expect("read the run")
            .expect("the run exists")
            .status;
        let expected = if commit {
            RunStatus::Running
        } else {
            RunStatus::Stopped
        };
        assert_eq!(status, expected, "the run (committed: {commit})");
    }
    db.drop_db().await;
}

/// MOD-125 M3 D2, the other half of the twin: a stop inserted after the resume's gate read (the
/// insert uncommitted, so the read sees no row and takes no lock on it) does not hold the resume
/// off. The run comes back `running` under the resumer's lease, and once the stop commits
/// `pending_stops` lists it for that owner, so M2 stops it again.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_committed_after_a_resume_finds_the_run_running_and_listed() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let run = stopped_in_a_stopped_workspace(&db).await;
    assert!(
        db.store
            .resume_workspace(ids::WORKSPACE_PLATFORM)
            .await
            .expect("resume the workspace"),
        "the workspace resumes"
    );
    let mut holder = db.pool.begin().await.expect("begin holder");
    sqlx::query(
        "INSERT INTO workspace_stop (workspace_id, mode, requested_by, requested_at)
         VALUES ($1, 'forced', $2, clock_timestamp())",
    )
    .bind(ids::WORKSPACE_PLATFORM.as_uuid())
    .bind(ids::USER.as_uuid())
    .execute(&mut *holder)
    .await
    .expect("the holder stops the workspace, uncommitted");
    let resumer = uuid::Uuid::now_v7();
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            db.store
                .resume_run(run, ids::BOX, resumer, TimeDelta::minutes(5)),
        )
        .await
        .expect("the resume does not wait on an uncommitted insert")
        .expect("the resume reads"),
        "the resume goes through"
    );
    holder.commit().await.expect("the holder commits the stop");
    assert_eq!(
        db.store
            .pending_stops(resumer)
            .await
            .expect("read the stops"),
        vec![htui_core::model::PendingStop {
            run,
            mode: StopMode::Forced
        }],
        "the resumed run is the resumer's to stop"
    );
    db.drop_db().await;
}

/// MOD-125 M2 R1 (review M-1): the reverse order. A cancel in flight (the run share-locked as
/// `request_cancel` locks it, its row inserted, uncommitted) holds a stop off: `stop_run` waits on
/// the run and, once the cancel commits, reads the pending cancel and answers `false` (the cancel
/// wins, D4); the run stays `running` and its owner's, for the cancel's executor to apply.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_racing_a_cancel_waits_for_it_and_leaves_the_run_to_it() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, _step, owner) = leased_running_step(&db).await;
    let mut holder = db.pool.begin().await.expect("begin holder");
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .expect("read the holder's pid");
    sqlx::query("SELECT 1 FROM run WHERE id = $1 FOR SHARE")
        .bind(run.as_uuid())
        .execute(&mut *holder)
        .await
        .expect("the holder share-locks the run as request_cancel does");
    sqlx::query(
        "INSERT INTO run_command (id, run_id, kind, issued_by, issued_box)
         VALUES ($1, $2, 'cancel', $3, $4)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(run.as_uuid())
    .bind(ids::USER.as_uuid())
    .bind(ids::BOX.as_uuid())
    .execute(&mut *holder)
    .await
    .expect("the holder writes the cancel, uncommitted");
    let store = db.store.clone();
    let stop = tokio::spawn(async move { store.stop_run(run, owner).await });
    wait_blocked_on(&db, holder_pid, "the stop").await;
    assert!(
        !stop.is_finished(),
        "the stop answered while the cancel was in flight"
    );
    holder
        .commit()
        .await
        .expect("the holder commits the cancel");
    let answer = tokio::time::timeout(std::time::Duration::from_secs(5), stop)
        .await
        .expect("the stop answers within 5 s")
        .expect("the stop task joins");
    assert_eq!(
        answer,
        Ok(false),
        "the stop reads the committed cancel and leaves the run to it"
    );
    let status: String = sqlx::query_scalar("SELECT status FROM run WHERE id = $1")
        .bind(run.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the run's status");
    assert_eq!(status, "running", "the run still runs");
    assert!(
        db.store
            .refresh_lease(run, owner, TimeDelta::minutes(30))
            .await
            .expect("refresh the lease"),
        "and is still the owner's"
    );
    db.drop_db().await;
}

/// MOD-125 D6 (blueprint F5 and T3.3, as amended by review round R1): under its run locks the
/// sweep reads a stopped workspace's running steps plainly, then locks them `SKIP LOCKED`, so a run
/// whose step another transaction holds is **deferred**: the sweep answers promptly, neither
/// settling nor adopting it, and the next sweep after the holder commits settles it as `stopped`,
/// its lease released. X's claim takes a zero TTL, so its lease lapses at once while X still owns
/// it: the run is abandoned without a `release_lease`.
#[tokio::test(flavor = "multi_thread")]
async fn adopt_runs_defers_a_stopped_run_whose_step_is_held() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (x, y) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
    let lease = TimeDelta::minutes(30);
    let run = db
        .store
        .create_run(NewRun {
            workspace_id: Some(ids::WORKSPACE_PLATFORM),
            ..race_run(ids::HTUI_ANA_2)
        })
        .await
        .expect("queue a scoped graph run")
        .id;
    assert_eq!(
        db.store
            .claim_run(run, ids::BOX, x, Utc::now(), TimeDelta::zero())
            .await
            .expect("claim the run"),
        Claim::Admitted,
        "X leases the run, for no time at all"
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
                Utc::now(),
            )
            .await
            .expect("start the step"),
        "the step starts"
    );
    db.store
        .stop_workspace(
            ids::WORKSPACE_PLATFORM,
            StopMode::Graceful,
            ids::USER,
            Utc::now(),
        )
        .await
        .expect("stop the workspace");

    let mut holder = db.pool.begin().await.expect("begin the holder");
    sqlx::query("SELECT 1 FROM run_step WHERE id = $1 FOR UPDATE")
        .bind(step.as_uuid())
        .fetch_one(&mut *holder)
        .await
        .expect("the holder locks the step");
    let swept = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        db.store.adopt_runs(ids::BOX, y, lease),
    )
    .await
    .expect("the sweep never waits on the held step")
    .expect("the sweep answers");
    assert!(swept.is_empty(), "the deferred run is not adopted");
    let status: String = sqlx::query_scalar("SELECT status FROM run WHERE id = $1")
        .bind(run.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the run");
    assert_eq!(status, "running", "nor settled while its step is held");
    holder.commit().await.expect("the holder commits");

    let swept = db
        .store
        .adopt_runs(ids::BOX, y, lease)
        .await
        .expect("the next sweep answers");
    assert!(swept.is_empty(), "the settled run is not adopted either");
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
        "the next sweep settles the run and its step"
    );
    let lease_owner: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT lease_owner FROM run WHERE id = $1")
            .bind(run.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the lease owner");
    assert_eq!(lease_owner, None, "and releases X's lapsed lease");

    db.drop_db().await;
}
