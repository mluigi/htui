//! The `overlap` topic of `auto_queue`.

use super::*;

/// (g1) Criterion 26, manual first: an auto run that overlaps a live manual one waits `queued`
/// (a parked run still holds its scope, invariant 6), and is claimed once the manual run ends.
#[tokio::test]
async fn a_manual_run_holds_off_an_overlapping_auto_run() {
    let h = Harness::overlapping().await;
    let backend = h.backend();
    let sink = TestSink::default();
    let mut runtime = h.runtime();
    let manual = mint_ana(&h.store, "manual", 0).await;
    let _ = runtime
        .serve_request(&backend, &sink, 1, start_run(manual), &LiveChats::default())
        .await;
    eventually("the manual run runs", || {
        has_run_at(&h.store, manual, RunStatus::Running)
    })
    .await;

    let auto = mint_ana(&h.store, "auto", 0).await;
    h.queue(auto).await;
    h.resume().await;
    runtime.sweep_with(&backend, &sink);
    eventually("the auto run exists", || async {
        !h.runs(auto).await.is_empty()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let waiting = h.only_run(auto).await;
    assert_eq!(
        waiting.status,
        RunStatus::Queued,
        "the claim refused it (Overlaps)"
    );
    assert_eq!(waiting.mode, RunMode::Auto);

    h.parts.open();
    settle(&mut runtime).await;
    let manual_run = h.only_run(manual).await;
    assert_eq!(manual_run.status, RunStatus::AwaitingApproval);
    assert_eq!(
        h.only_run(auto).await.status,
        RunStatus::Queued,
        "the parked manual run still holds the scope"
    );

    h.store
        .finish_run(manual_run.id, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("a parked run cancels");
    runtime.sweep_with(&backend, &sink);
    settle(&mut runtime).await;
    let auto_run = h.only_run(auto).await;
    assert_eq!(auto_run.id, waiting.id);
    assert_eq!(
        auto_run.status,
        RunStatus::AwaitingApproval,
        "claimed once the manual run ended"
    );
}

/// (g2) Criterion 26, auto first: a manual `StartRun` that overlaps a running auto run is
/// refused `Overlaps`, and its run is claimed once the auto run ends.
#[tokio::test]
async fn an_auto_run_holds_off_an_overlapping_manual_run() {
    let h = Harness::overlapping().await;
    let backend = h.backend();
    let sink = TestSink::default();
    let mut runtime = h.runtime();
    let auto = mint_ana(&h.store, "auto", 0).await;
    h.queue(auto).await;
    h.resume().await;
    runtime.sweep_with(&backend, &sink);
    eventually("the auto run runs", || {
        has_run_at(&h.store, auto, RunStatus::Running)
    })
    .await;

    let manual = mint_ana(&h.store, "manual", 0).await;
    let _ = runtime
        .serve_request(&backend, &sink, 7, start_run(manual), &LiveChats::default())
        .await;
    match sink.reply(7).await {
        RunReply::Failed { message, .. } => {
            assert!(message.contains("overlaps run"), "{message}");
        }
        other => panic!("the manual StartRun is refused, not {other:?}"),
    }
    assert_eq!(h.only_run(manual).await.status, RunStatus::Queued);

    h.parts.open();
    settle(&mut runtime).await;
    let auto_run = h.only_run(auto).await;
    assert_eq!(auto_run.status, RunStatus::AwaitingApproval);
    assert_eq!(
        h.only_run(manual).await.status,
        RunStatus::Queued,
        "the parked auto run still holds the scope"
    );

    h.store
        .finish_run(auto_run.id, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("a parked run cancels");
    runtime.sweep_with(&backend, &sink);
    settle(&mut runtime).await;
    assert_eq!(
        h.only_run(manual).await.status,
        RunStatus::AwaitingApproval,
        "claimed once the auto run ended"
    );
}

/// (h) D6: two runtimes over one store admit each item once (`create_run`'s status CAS).
#[tokio::test]
async fn two_runtimes_on_one_store_admit_each_item_once() {
    let h = Harness::open().await;
    let (x, y) = (
        mint_ana(&h.store, "x", 1).await,
        mint_ana(&h.store, "y", 0).await,
    );
    h.queue(x).await;
    h.queue(y).await;
    h.resume().await;
    let backend = h.backend();
    let mut first = h.runtime();
    let mut second = h.runtime();
    first.sweep_with(&backend, &TestSink::default());
    second.sweep_with(&backend, &TestSink::default());
    settle(&mut first).await;
    settle(&mut second).await;
    for item in [x, y] {
        let run = h.only_run(item).await;
        assert_eq!(run.mode, RunMode::Auto);
    }
}

/// (i) I-1: the TUI on a `worker` box admits nothing; that box's worker does.
#[tokio::test]
async fn a_tui_on_a_worker_box_admits_nothing() {
    let h = Harness::open().await;
    let edited = h
        .store
        .edit_box(
            ids::BOX,
            0,
            BoxEdit {
                executor: Some(Executor::Worker),
                ..BoxEdit::default()
            },
        )
        .await
        .expect("the edit answers");
    assert!(matches!(edited, CasOutcome::Applied(_)), "{edited:?}");
    let item = mint_ana(&h.store, "item", 0).await;
    h.queue(item).await;
    h.resume().await;
    let backend = h.backend();

    let mut tui = h.runtime();
    tui.sweep_with(&backend, &TestSink::default());
    settle(&mut tui).await;
    assert!(h.runs(item).await.is_empty(), "not the TUI's box to run");

    let mut worker = h.runtime().with_role(Role::Worker);
    worker.sweep_with(&backend, &TestSink::default());
    settle(&mut worker).await;
    assert_eq!(h.only_run(item).await.mode, RunMode::Auto);
}

/// (k) D8: with one slot and a single explicit sweep, the second entry can only be admitted by
/// the wake of the first walk's rest.
#[tokio::test]
async fn a_rested_walk_wakes_the_sweep() {
    let h = Harness::with_box_settings(json!({ "max_concurrent_items": 1 })).await;
    h.parts.open();
    let first = mint_ana(&h.store, "first", 1).await;
    let second = mint_ana(&h.store, "second", 0).await;
    h.queue(first).await;
    h.queue(second).await;
    h.resume().await;
    let mut runtime = h.runtime();
    runtime.sweep_with(&h.backend(), &TestSink::default());
    settle(&mut runtime).await;
    let (one, two) = (h.only_run(first).await, h.only_run(second).await);
    assert_eq!(one.status, RunStatus::AwaitingApproval);
    assert_eq!(two.status, RunStatus::AwaitingApproval);
    let parked_at = h
        .store
        .run_steps(one.id)
        .await
        .expect("the read answers")
        .iter()
        .filter_map(|step| step.finished_at)
        .max()
        .expect("the first run's steps finished");
    assert!(
        two.queued_at >= parked_at,
        "the second run was created after the first parked: {} < {parked_at}",
        two.queued_at
    );
}
