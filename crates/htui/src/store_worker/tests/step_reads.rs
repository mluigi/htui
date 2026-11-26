//! The step, worker-log and activity reads, and the failure each names.

use super::*;

#[tokio::test]
async fn serve_documents_notes_and_runs_answer_their_variants() {
    let backend = demo();
    let StoreReply::Documents(docs) =
        serve(&backend, &StoreRequest::Documents(ids::HTUI_FEAT_1)).await
    else {
        panic!("wrong reply variant")
    };
    assert_eq!(docs.len(), 3, "prd v1 plus plan v1 and v2");

    let StoreReply::Notes(notes) = serve(&backend, &StoreRequest::Notes(ids::HTUI_FEAT_1)).await
    else {
        panic!("wrong reply variant")
    };
    assert_eq!(notes.len(), 2);

    let StoreReply::Runs(runs) = serve(&backend, &StoreRequest::Runs(ids::HTUI_FEAT_1)).await
    else {
        panic!("wrong reply variant")
    };
    // Newest first (MOD-144): the stepless rework `RUN_4`, then the walked `RUN_1`.
    assert_eq!(
        runs.iter().map(|run| run.id).collect::<Vec<_>>(),
        [ids::RUN_4, ids::RUN_1]
    );
    assert_eq!(runs[1].steps.len(), 4);
}

/// The read behind replay (MOD-2 D38): the `plan` step's eight fixture rows, in `seq` order.
#[tokio::test]
async fn step_events_answers_the_rows_of_a_recorded_step() {
    let backend = demo();
    let StoreReply::StepEvents { step_id, events } =
        serve(&backend, &StoreRequest::StepEvents(ids::STEP_PLAN)).await
    else {
        panic!("wrong reply variant")
    };
    assert_eq!(step_id, ids::STEP_PLAN, "the reply names the step it read");
    let events = events.expect("the fixture records the plan step");
    assert_eq!(events.len(), 8);
    assert!(
        events.windows(2).all(|pair| pair[0].seq < pair[1].seq),
        "the rows arrive in `seq` order, which is replay order"
    );
}

/// MOD-72 plan D4: the Runs flow's chip read, through the ordinary read path.
#[tokio::test]
async fn tool_calls_answers_the_item_s_per_step_counts() {
    let backend = demo();
    let StoreReply::ToolCalls { item, counts } = serve(
        &backend,
        &StoreRequest::ToolCalls {
            item: ids::HTUI_FEAT_1,
        },
    )
    .await
    else {
        panic!("wrong reply variant")
    };
    assert_eq!(item, ids::HTUI_FEAT_1, "the reply names the item it read");
    assert_eq!(
        counts,
        vec![ToolCallCount {
            step: ids::STEP_PLAN,
            tool_kind: "read".to_owned(),
            calls: 1,
        }],
        "the fixture's one read on the plan step"
    );
    assert_eq!(StoreRequest::ToolCalls { item }.name(), "tool_calls");

    let StoreReply::ToolCalls { counts, .. } = serve(
        &backend,
        &StoreRequest::ToolCalls {
            item: ids::HTUI_ANA_2,
        },
    )
    .await
    else {
        panic!("wrong reply variant")
    };
    assert!(counts.is_empty(), "an item with no run has no chips");
}

/// `None` is "not on this box", and every backend answers it for a step it holds no row of -
/// including a step that exists and recorded nothing (`STEP_PRD`).
#[tokio::test]
async fn a_step_this_backend_does_not_hold_answers_none() {
    let backend = demo();
    for step in [ids::STEP_PRD, StepId::new()] {
        let StoreReply::StepEvents { step_id, events } =
            serve(&backend, &StoreRequest::StepEvents(step)).await
        else {
            panic!("wrong reply variant")
        };
        assert_eq!(step_id, step);
        assert_eq!(
            events, None,
            "no row for {step} is `None`, not an empty log"
        );
    }
}

/// `Some(vec![])` stays in the reply type even though no backend produces it (D38).
///
/// All three read "no rows" as "not cached" (`mem.rs`'s `step_log`, `pg/read.rs`'s
/// `then_some`, `cache/read.rs`'s early return), so an empty log is currently unreachable
/// through this request. The type keeps it representable anyway: "the step is here and
/// recorded nothing" is a different sentence from "the step is not on this box", and the day
/// a backend can say the first one the view must not read it as the second.
#[tokio::test]
async fn a_served_step_log_is_never_empty_but_the_reply_can_be() {
    let backend = demo();
    for step in [ids::STEP_PRD, ids::STEP_PLAN, ids::STEP_R2_PRD] {
        let StoreReply::StepEvents { events, .. } =
            serve(&backend, &StoreRequest::StepEvents(step)).await
        else {
            panic!("wrong reply variant")
        };
        assert!(
            events.as_ref().is_none_or(|rows| !rows.is_empty()),
            "a backend answers rows or `None`, never an empty log: {step}"
        );
    }
    assert!(
        matches!(
            StoreReply::StepEvents {
                step_id: ids::STEP_PRD,
                events: Some(Vec::new()),
            },
            StoreReply::StepEvents {
                events: Some(_),
                ..
            }
        ),
        "and the reply can still carry one, which is the distinction D38 is about"
    );
}

/// A store error carries [`StoreRequest::name`] into the status line, this request included.
#[tokio::test]
async fn a_failed_step_events_read_names_the_request() {
    let identity = Identity {
        box_id: BoxId::new(),
        hostname: "HTUI-TEST".to_owned(),
    };
    let pg = PgStore::lazy(
        "postgres://nobody:nothing@127.0.0.1:1/none",
        &identity,
        std::time::Duration::from_millis(250),
    )
    .expect("a lazy pool opens no socket");
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "step-events-failed", 1)
        .await
        .expect("open a throwaway mirror");
    let backend = Backend::Online {
        pg,
        cache: cache.clone(),
    };

    let reply = serve(&backend, &StoreRequest::StepEvents(ids::STEP_PLAN)).await;
    assert!(
        matches!(
            &reply,
            StoreReply::Failed {
                request: "step_events",
                ..
            }
        ),
        "the asking view is told which read failed: {reply:?}"
    );

    cache.close().await;
}

/// MOD-122 M2 D10: the Logs tab's read answers the memory store's rows, oldest first, the
/// newest page for `after: None` and the rows past the cursor for `Some`.
#[tokio::test]
async fn worker_logs_answers_the_memory_store_s_rows() {
    use htui_core::store::WorkerLogStore as _;

    let store = MemStore::demo();
    let lines: Vec<_> = ["one", "two", "three"]
        .into_iter()
        .map(worker_line)
        .collect();
    store
        .append_worker_logs(ids::BOX, &lines)
        .await
        .expect("the fixture box takes three");
    let backend = Backend::memory(store);

    let StoreReply::WorkerLogs(all) =
        serve(&backend, &StoreRequest::WorkerLogs { after: None }).await
    else {
        panic!("wrong reply variant")
    };
    let texts: Vec<&str> = all.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(texts, ["one", "two", "three"]);

    let after = Some(all[0].id);
    let StoreReply::WorkerLogs(newer) = serve(&backend, &StoreRequest::WorkerLogs { after }).await
    else {
        panic!("wrong reply variant")
    };
    let texts: Vec<&str> = newer.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(texts, ["two", "three"], "only the rows past the cursor");
}

/// MOD-122 M2 blueprint F5: offline there is no worker log to read, so the answer is empty
/// (the tab merges it, adding nothing), never a refusal.
#[tokio::test]
async fn worker_logs_offline_answers_empty() {
    let _keyring = htui_store::testkit::mock_keyring().await;
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "worker-logs-offline", 1)
        .await
        .expect("open a throwaway mirror");
    let backend = Backend::Offline {
        cache: cache.clone(),
        since: Some(Utc::now()),
    };
    let reply = serve(&backend, &StoreRequest::WorkerLogs { after: None }).await;
    assert!(
        matches!(&reply, StoreReply::WorkerLogs(lines) if lines.is_empty()),
        "{reply:?}"
    );
    cache.close().await;
}

/// MOD-122 M2 D10: a refused read names itself, so the Logs tab can absorb it.
#[tokio::test]
async fn a_failed_worker_logs_read_names_the_request() {
    let identity = Identity {
        box_id: BoxId::new(),
        hostname: "HTUI-TEST".to_owned(),
    };
    let pg = PgStore::lazy(
        "postgres://nobody:nothing@127.0.0.1:1/none",
        &identity,
        std::time::Duration::from_millis(250),
    )
    .expect("a lazy pool opens no socket");
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "worker-logs-failed", 1)
        .await
        .expect("open a throwaway mirror");
    let backend = Backend::Online {
        pg,
        cache: cache.clone(),
    };
    let reply = serve(&backend, &StoreRequest::WorkerLogs { after: Some(7) }).await;
    assert!(
        matches!(
            &reply,
            StoreReply::Failed {
                request: "worker_logs",
                ..
            }
        ),
        "{reply:?}"
    );
    cache.close().await;
}

/// MOD-122 M3 plan D1, D8: the panel's read answers the memory store's events oldest first,
/// the pinned set, and the workspaces `Workspaces` answers; `after` is exclusive.
#[tokio::test]
async fn activity_answers_the_memory_store_s_events_pins_and_workspaces() {
    use htui_core::model::ActivityKind;

    let store = MemStore::demo();
    let started = store.push_activity(feat_2_event(ActivityKind::RunStarted));
    let unblock = store.push_activity(feat_2_event(ActivityKind::Unblock));
    let backend = Backend::memory(store);
    let StoreReply::Workspaces(expected) = serve(&backend, &StoreRequest::Workspaces).await else {
        panic!("wrong reply variant")
    };
    assert!(!expected.is_empty(), "the fixture has workspaces");

    let StoreReply::Activity { page, workspaces } =
        serve(&backend, &StoreRequest::Activity { after: None }).await
    else {
        panic!("wrong reply variant")
    };
    let ids: Vec<i64> = page.events.iter().map(|event| event.id).collect();
    assert_eq!(ids, [started, unblock]);
    let pinned: Vec<i64> = page.pinned.iter().map(|event| event.id).collect();
    assert_eq!(pinned, [unblock], "the blocked item's unblock waits");
    let names = |list: &[WorkspaceSummary]| -> Vec<String> {
        list.iter().map(|w| w.name.clone()).collect()
    };
    assert_eq!(names(&workspaces), names(&expected));

    let StoreReply::Activity { page, .. } = serve(
        &backend,
        &StoreRequest::Activity {
            after: Some(started),
        },
    )
    .await
    else {
        panic!("wrong reply variant")
    };
    let ids: Vec<i64> = page.events.iter().map(|event| event.id).collect();
    assert_eq!(ids, [unblock], "only the events past the cursor");
    let pinned: Vec<i64> = page.pinned.iter().map(|event| event.id).collect();
    assert_eq!(pinned, [unblock], "the pins whatever the cursor");
}

/// MOD-122 M3 plan D8, review R1 M1: offline and while connecting there is no feed to read,
/// so the read is refused, named `activity`. An empty page would replace the panel's pinned
/// rows with nothing for the whole outage; a refusal keeps the last rows (`App::absorbed`).
#[tokio::test]
async fn activity_offline_or_connecting_answers_failed() {
    let _keyring = htui_store::testkit::mock_keyring().await;
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "activity-offline", 1)
        .await
        .expect("open a throwaway mirror");
    for since in [Some(Utc::now()), None] {
        let backend = Backend::Offline {
            cache: cache.clone(),
            since,
        };
        let reply = serve(&backend, &StoreRequest::Activity { after: None }).await;
        assert!(
            matches!(
                &reply,
                StoreReply::Failed {
                    request: "activity",
                    message,
                } if message == DATABASE_UNREACHABLE
            ),
            "since {since:?}: {reply:?}"
        );
    }
    cache.close().await;
}

/// MOD-116 M1 D6: one row per demo workspace, through the writer, with its runs counted by
/// unfinished status (`fixtures.rs`: Platform's `RUN_4` running, a queued and a parked run;
/// Graphics' `RUN_8` stopped) and no stop row.
#[tokio::test]
async fn serve_workspace_run_counts_answers_every_demo_workspace() {
    let reply = serve(&demo(), &StoreRequest::WorkspaceRunCounts).await;
    let StoreReply::WorkspaceRunCounts(rows) = reply else {
        panic!("expected the counts, got {reply:?}");
    };
    let counts = |workspace| {
        let row = rows
            .iter()
            .find(|row| row.workspace_id == workspace)
            .unwrap_or_else(|| panic!("a row for {workspace}: {rows:?}"));
        (
            row.queued,
            row.running,
            row.awaiting_approval,
            row.stopped,
            row.stop.clone(),
        )
    };
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(counts(ids::WORKSPACE_GRAPHICS), (0, 0, 0, 1, None));
    assert_eq!(counts(ids::WORKSPACE_PLATFORM), (1, 1, 1, 0, None));
}

/// MOD-116 M1 D6: `workspace_stop` is not mirrored, so offline (and while connecting) the
/// counts are refused before any read, named `workspace_run_counts`; the shell absorbs it.
#[tokio::test]
async fn an_offline_backend_refuses_the_run_counts_read() {
    let _keyring = htui_store::testkit::mock_keyring().await;
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "run-counts-offline", 1)
        .await
        .expect("open a throwaway mirror");
    for since in [Some(Utc::now()), None] {
        let backend = Backend::Offline {
            cache: cache.clone(),
            since,
        };
        let reply = serve(&backend, &StoreRequest::WorkspaceRunCounts).await;
        assert!(
            matches!(
                &reply,
                StoreReply::Failed {
                    request: "workspace_run_counts",
                    message,
                } if message.ends_with(DATABASE_UNREACHABLE)
            ),
            "since {since:?}: {reply:?}"
        );
    }
    cache.close().await;
}

/// An `Online` backend over a database nobody listens on, and its mirror.
async fn unreachable_online(name: &str) -> (Backend, CacheStore, tempfile::TempDir) {
    let identity = Identity {
        box_id: BoxId::new(),
        hostname: "HTUI-TEST".to_owned(),
    };
    let pg = PgStore::lazy(
        "postgres://nobody:nothing@127.0.0.1:1/none",
        &identity,
        std::time::Duration::from_millis(250),
    )
    .expect("a lazy pool opens no socket");
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), name, 1)
        .await
        .expect("open a throwaway mirror");
    let backend = Backend::Online {
        pg,
        cache: cache.clone(),
    };
    (backend, cache, root)
}

/// MOD-122 M3 plan D8: a refused read names itself, so `App::absorbed` can absorb it.
#[tokio::test]
async fn a_failed_activity_read_names_the_request() {
    let (backend, cache, _root) = unreachable_online("activity-failed").await;
    let reply = serve(&backend, &StoreRequest::Activity { after: Some(7) }).await;
    assert!(
        matches!(
            &reply,
            StoreReply::Failed {
                request: "activity",
                ..
            }
        ),
        "{reply:?}"
    );
    cache.close().await;
}
