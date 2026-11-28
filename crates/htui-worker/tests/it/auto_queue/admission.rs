//! The `admission` topic of `auto_queue`.

use super::*;

// ---------------------------------------------------------------------------------------------
// The cases over `Backend::Memory`
// ---------------------------------------------------------------------------------------------

/// (a) D2: no open batch, no admission.
#[tokio::test]
async fn a_paused_box_admits_nothing() {
    let h = Harness::open().await;
    let (x, y) = (
        mint_ana(&h.store, "x", 0).await,
        mint_ana(&h.store, "y", 0).await,
    );
    h.queue(x).await;
    h.queue(y).await;
    let mut runtime = h.runtime();
    runtime.sweep_with(&h.backend(), &TestSink::default());
    settle(&mut runtime).await;
    assert!(h.runs(x).await.is_empty());
    assert!(h.runs(y).await.is_empty());
}

/// (b) D4, D6, D7, D8: queue order up to the cap, every run `auto` under the batch; the third
/// entry is admitted by the wake of a rested walk.
#[tokio::test]
async fn a_resumed_box_admits_in_queue_order_up_to_the_cap() {
    let h = Harness::new().await;
    let p0 = mint_ana(&h.store, "p0", 0).await;
    let p2 = mint_ana(&h.store, "p2", 2).await;
    let p1 = mint_ana(&h.store, "p1", 1).await;
    for item in [p0, p2, p1] {
        h.queue(item).await;
    }
    let batch = h.resume().await;
    let mut runtime = h.runtime();
    runtime.sweep_with(&h.backend(), &TestSink::default());

    eventually("p2 and p1 run", || async {
        has_run_at(&h.store, p2, RunStatus::Running).await
            && has_run_at(&h.store, p1, RunStatus::Running).await
    })
    .await;
    let (r2, r1) = (h.only_run(p2).await, h.only_run(p1).await);
    assert_eq!((r2.mode, r1.mode), (RunMode::Auto, RunMode::Auto));
    let mut members: Vec<RunId> = h
        .store
        .batch_runs(batch)
        .await
        .expect("the read answers")
        .into_iter()
        .map(|(run, _)| run)
        .collect();
    members.sort();
    let mut expected = vec![r2.id, r1.id];
    expected.sort();
    assert_eq!(
        members, expected,
        "the batch holds exactly the admitted runs"
    );
    assert!(
        h.runs(p0).await.is_empty(),
        "the cap is 2 and both slots are running"
    );

    h.parts.open();
    settle(&mut runtime).await;
    let r0 = h.only_run(p0).await;
    assert_eq!(r0.mode, RunMode::Auto);
    assert_eq!(r0.status, RunStatus::AwaitingApproval, "parked at verdict");
    assert!(
        h.store
            .batch_runs(batch)
            .await
            .expect("the read answers")
            .iter()
            .any(|(run, _)| *run == r0.id),
        "the woken admission is in the batch too"
    );
}

/// MOD-125 D3: the queue runner copies the entry's workspace onto the run it admits, so a
/// workspace stop gates an auto run's claim as it gates a manual one; an unscoped entry's run
/// carries none.
#[tokio::test]
async fn admit_records_the_entrys_workspace_on_the_run() {
    let h = Harness::open().await;
    let scoped = mint_ana(&h.store, "scoped", 1).await;
    let unscoped = mint_ana(&h.store, "unscoped", 0).await;
    h.store
        .queue_item(
            scoped,
            ids::BOX,
            Some(ids::WORKSPACE_PLATFORM),
            ids::USER,
            Utc::now(),
        )
        .await
        .expect("the item queues");
    h.queue(unscoped).await;
    h.resume().await;
    let mut runtime = h.runtime();
    h.sweep(&mut runtime).await;

    for (item, workspace) in [(scoped, Some(ids::WORKSPACE_PLATFORM)), (unscoped, None)] {
        let admitted = h.only_run(item).await;
        assert_eq!(admitted.mode, RunMode::Auto, "the queue runner admitted it");
        let run = h
            .store
            .run(admitted.id)
            .await
            .expect("the read answers")
            .expect("the run exists");
        assert_eq!(
            run.workspace_id, workspace,
            "the run carries its queue entry's workspace"
        );
    }
}

/// MOD-125 M2 D8: a stopped workspace's entries stay queued and untouched, and do not count
/// toward the `Stalled` drain: a stop never closes a batch. Another workspace's entry is admitted
/// beside them; once the batch's only other entry is spent, the held one still keeps the batch
/// open; the workspace's resume admits it under the same batch.
#[tokio::test]
async fn admit_skips_a_stopped_workspaces_entries_without_draining_the_batch() {
    let h = Harness::open().await;
    let other = h
        .store
        .create_workspace(htui_core::model::NewWorkspace {
            id: htui_core::model::WorkspaceId::new(),
            slug: "other".to_owned(),
            name: "Other".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the workspace is created")
        .id;
    let x = mint_ana(&h.store, "x", 1).await;
    let y = mint_ana(&h.store, "y", 0).await;
    for (item, workspace) in [(x, ids::WORKSPACE_PLATFORM), (y, other)] {
        h.store
            .queue_item(item, ids::BOX, Some(workspace), ids::USER, Utc::now())
            .await
            .expect("the item queues");
    }
    let batch = h.resume().await;
    h.store
        .stop_workspace(
            ids::WORKSPACE_PLATFORM,
            htui_core::model::StopMode::Graceful,
            ids::USER,
            Utc::now(),
        )
        .await
        .expect("the stop is recorded");
    let mut runtime = h.runtime();

    h.sweep(&mut runtime).await;
    assert!(
        h.admitted_under(y, batch).await,
        "the other workspace's entry runs"
    );
    let y_run = h.only_run(y).await;
    let row = h
        .store
        .run(y_run.id)
        .await
        .expect("the read answers")
        .expect("the run exists");
    assert_eq!(row.workspace_id, Some(other));
    assert!(
        h.runs(x).await.is_empty(),
        "the stopped workspace's entry waits"
    );
    assert_eq!(open_batch(&h).await, Some(batch));

    // Y's run ends (a cancel sticks for the batch): only the held X is left.
    h.store
        .finish_run(y_run.id, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("the run cancels");
    h.sweep(&mut runtime).await;
    assert!(h.runs(x).await.is_empty(), "still held");
    assert_eq!(
        open_batch(&h).await,
        Some(batch),
        "a stop never drains the batch"
    );
    assert!(
        queued(&h).await.contains(&x),
        "the held entry keeps its place"
    );

    assert!(
        h.store
            .resume_workspace(ids::WORKSPACE_PLATFORM)
            .await
            .expect("the resume answers")
    );
    h.sweep(&mut runtime).await;
    assert!(
        h.admitted_under(x, batch).await,
        "the resume admits it under the same batch"
    );
}

/// (c) D5: an entry `ready_items` does not hold waits, and is admitted once it is ready. M3 D4
/// (L4): the wait stalls the batch, which closes, so the unblocked entry runs after a resume.
#[tokio::test]
async fn a_queued_item_that_is_not_ready_waits_then_runs() {
    let h = Harness::open().await;
    let item = mint_ana(&h.store, "blocked", 0).await;
    assert!(
        h.store
            .transition(item, Status::Open, Status::Blocked)
            .await
            .expect("open -> blocked is legal")
    );
    h.queue(item).await;
    h.resume().await;
    let mut runtime = h.runtime();
    runtime.sweep_with(&h.backend(), &TestSink::default());
    settle(&mut runtime).await;
    assert!(h.runs(item).await.is_empty(), "a blocked item is not ready");
    assert_eq!(
        h.store
            .open_batch_of(ids::BOX)
            .await
            .expect("the read answers"),
        None,
        "nothing admissible and nothing live: the batch stalled and closed"
    );

    assert!(
        h.store
            .transition(item, Status::Blocked, Status::Open)
            .await
            .expect("blocked -> open is legal")
    );
    let next = h.resume().await;
    runtime.sweep_with(&h.backend(), &TestSink::default());
    settle(&mut runtime).await;
    assert_eq!(h.only_run(item).await.mode, RunMode::Auto);
    assert!(
        h.admitted_under(item, next).await,
        "under the resume's batch"
    );
}

/// (d) PRD D1, blueprint deviation 7: an item whose tags the box lacks is not ready, so it waits
/// `open` and unnoted, and the next entry is admitted in the same sweep.
#[tokio::test]
async fn a_queued_item_missing_a_tag_waits_unblocked() {
    let h = Harness::open().await;
    let cuda = mint(&h.store, "cuda", 5, vec!["cuda".to_owned()]).await;
    let plain = mint_ana(&h.store, "plain", 0).await;
    h.queue(cuda).await;
    h.queue(plain).await;
    let notes = h.store.notes(cuda).await.expect("the read answers").len();
    h.resume().await;
    let mut runtime = h.runtime();
    runtime.sweep_with(&h.backend(), &TestSink::default());
    settle(&mut runtime).await;
    assert!(h.runs(cuda).await.is_empty());
    assert_eq!(h.status(cuda).await, Status::Open);
    assert_eq!(
        h.store.notes(cuda).await.expect("the read answers").len(),
        notes,
        "no note"
    );
    assert_eq!(h.only_run(plain).await.mode, RunMode::Auto);
}

/// MOD-133 F2 L5: an entry whose run the integrate rules refuse (here the project's `integrate`
/// default is not a mode) is noted on its item once per batch, with the refusal's sentence, and
/// stays queued and `open`; a later sweep of the same batch notes nothing more.
#[tokio::test]
async fn an_integrate_refusal_is_noted_once_per_batch() {
    let h = Harness::overlapping().await;
    h.parts.open();
    let mut settings = h
        .store
        .project_settings(ids::PROJECT_HTUI)
        .await
        .expect("the read answers")
        .expect("the project exists");
    if !settings.is_object() {
        settings = json!({});
    }
    settings
        .as_object_mut()
        .expect("an object")
        .insert("integrate".to_owned(), json!("bogus"));
    h.store.set_project_settings(ids::PROJECT_HTUI, settings);
    let item = mint_ana(&h.store, "refused", 0).await;
    h.queue(item).await;
    h.resume().await;
    let mut runtime = h.runtime();
    h.sweep(&mut runtime).await;
    h.sweep(&mut runtime).await;

    assert!(h.runs(item).await.is_empty(), "no run is created");
    assert_eq!(h.status(item).await, Status::Open);
    let notes: Vec<String> = h
        .store
        .notes(item)
        .await
        .expect("the read answers")
        .into_iter()
        .map(|note| note.body)
        .filter(|body| body.starts_with("the queue cannot start a run"))
        .collect();
    assert_eq!(
        notes,
        [
            "the queue cannot start a run: project setting `integrate` is \"bogus\", not one of \
          local, push, pull_request"
        ],
        "noted once, with the refusal's sentence"
    );
}

/// (d2) D6: an enqueue refusal (`NoTemplate` at resolution) is skipped and the next entry is
/// admitted in the same sweep.
#[tokio::test]
async fn an_enqueue_refusal_is_skipped_and_the_next_entry_admitted() {
    let h = Harness::open().await;
    let broken = mint_ana(&h.store, "broken", 5).await;
    repoint_at_no_template(&h.store, broken).await;
    let fine = mint_ana(&h.store, "fine", 0).await;
    h.queue(broken).await;
    h.queue(fine).await;
    h.resume().await;
    let mut runtime = h.runtime();
    runtime.sweep_with(&h.backend(), &TestSink::default());
    settle(&mut runtime).await;
    assert!(h.runs(broken).await.is_empty());
    assert_eq!(h.status(broken).await, Status::Open);
    assert_eq!(h.only_run(fine).await.mode, RunMode::Auto);
}

/// (e) Criterion 27, the pause half: a pause stops admission and cancels nothing.
#[tokio::test]
async fn pausing_stops_admission_and_leaves_running_runs_running() {
    let h = Harness::new().await;
    let items = [
        mint_ana(&h.store, "one", 2).await,
        mint_ana(&h.store, "two", 1).await,
        mint_ana(&h.store, "three", 0).await,
    ];
    for item in items {
        h.queue(item).await;
    }
    h.resume().await;
    let mut runtime = h.runtime();
    runtime.sweep_with(&h.backend(), &TestSink::default());
    eventually("two runs run", || async {
        has_run_at(&h.store, items[0], RunStatus::Running).await
            && has_run_at(&h.store, items[1], RunStatus::Running).await
    })
    .await;

    let closed = h
        .store
        .close_batch(ids::BOX, BatchClose::Paused, Utc::now())
        .await
        .expect("the write answers")
        .expect("a batch was open");
    assert_eq!(closed.closed_reason, Some(BatchClose::Paused));

    h.parts.open();
    settle(&mut runtime).await;
    for item in &items[..2] {
        let run = h.only_run(*item).await;
        assert_eq!(
            run.status,
            RunStatus::AwaitingApproval,
            "the pause cancelled nothing: the walk rested at verdict"
        );
    }
    assert!(
        h.runs(items[2]).await.is_empty(),
        "nothing admitted after the pause"
    );
    assert_eq!(
        h.store
            .open_batch_of(ids::BOX)
            .await
            .expect("the read answers"),
        None
    );
}
