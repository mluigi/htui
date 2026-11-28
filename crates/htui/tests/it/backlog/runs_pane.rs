//! The `runs_pane` topic of `backlog`.

use super::*;

// ---------------------------------------------------------------------------------------------
// The Runs poll (MOD-41 plan D16, OQ-3, blueprint §12).
// ---------------------------------------------------------------------------------------------

/// Rows down to htui `FEAT-3`, the item whose run (`RUN_2`) is the fixture's only active one.
const TO_FEAT_3: usize = 5;

/// 250 ms ticks between two `Runs` polls: a refresh is every fourth tick and a poll every fourth
/// refresh, so 4 s (D16; MOD-43 M2 P9, the hint listener's backstop).
const TICKS_PER_POLL: usize = 16;

/// `n` 250 ms ticks, each followed by a drive that serves what it asked for.
async fn tick(harness: &mut Harness, n: usize) {
    for _ in 0..n {
        harness.app().update(Action::Tick);
        harness.drive().await;
    }
}

/// The run-grid status cell of the only `graph` run on the pane: its mark's word (MOD-115 M4
/// E10), the glyph before it dropped.
fn run_status(frame: &str) -> Option<String> {
    detail_pane(frame).lines().find_map(|line| {
        if !line.starts_with("graph ") {
            return None;
        }
        let cell: String = line.chars().skip(7).take(11).collect();
        let (_glyph, word) = cell.trim().split_once(' ')?;
        Some(word.to_owned())
    })
}

/// The demo with `RUN_2`, `FEAT-3`'s queued run, moved on to `running` as a claim would.
async fn running_store() -> MemStore {
    let store = MemStore::demo();
    assert!(
        store
            .transition_run(
                ids::RUN_2,
                RunStatus::Queued,
                RunStatus::Running,
                demo_at(2, 9)
            )
            .await
            .expect("the run exists"),
        "`RUN_2` was queued"
    );
    store
}

/// D16: a run another process walks moves in the store; the pane re-reads it on the fourth
/// refresh (MOD-43 M2 P9), and not before.
#[tokio::test]
async fn the_runs_pane_rereads_an_active_run_every_poll() {
    let store = running_store().await;
    let mut harness = polled(store.clone()).await;
    down(&mut harness, TO_FEAT_3).await;
    sub_tab(&mut harness, 1);
    let frame = harness.render();
    assert_eq!(
        run_status(&frame).as_deref(),
        Some("running"),
        "FEAT-3's run shows running:\n{frame}"
    );

    assert!(
        store
            .transition_run(
                ids::RUN_2,
                RunStatus::Running,
                RunStatus::AwaitingApproval,
                demo_at(2, 10),
            )
            .await
            .expect("the run exists"),
        "the other process parks the run"
    );

    tick(&mut harness, TICKS_PER_POLL - 1).await;
    let frame = harness.render();
    assert_eq!(
        run_status(&frame).as_deref(),
        Some("running"),
        "fifteen ticks are three refreshes: no poll yet:\n{frame}"
    );

    tick(&mut harness, 1).await;
    let frame = harness.render();
    assert_eq!(
        run_status(&frame).as_deref(),
        Some("needs you"),
        "the sixteenth tick is the fourth refresh, and the poll shows the park:\n{frame}"
    );
    assert_eq!(harness.app().status, None, "and nothing failed");
}

/// D16: an item whose every run is terminal is not polled. A step written behind the pane's back
/// stays unseen through two poll periods, and a re-selection (which does read) shows it. MOD-144:
/// `ANA-1` (the cursor's first item), whose only run `RUN_3` is done; `FEAT-1` now has a live
/// rework run.
#[tokio::test]
async fn the_runs_pane_does_not_poll_a_finished_item() {
    let store = MemStore::demo();
    let mut harness = polled(store.clone()).await;
    sub_tab(&mut harness, 1);
    let frame = harness.render();
    assert_eq!(
        run_status(&frame).as_deref(),
        Some("done"),
        "ANA-1's only run is done:\n{frame}"
    );

    store
        .create_step(NewRunStep {
            id: StepId::new(),
            run_id: ids::RUN_3,
            position: 1,
            attempt: 1,
            fanout_index: 0,
            phase_name: "unpolled".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("sonnet".to_owned()),
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("the step lands");

    tick(&mut harness, 2 * TICKS_PER_POLL).await;
    let frame = harness.render();
    assert!(
        !frame.contains("unpolled"),
        "thirty-two ticks sent no `Runs` for an item with no active run:\n{frame}"
    );

    harness.key("k");
    harness.drive().await;
    harness.key("j");
    harness.drive().await;
    let frame = harness.render();
    assert!(
        frame.contains("unpolled"),
        "the step is there for a read to find:\n{frame}"
    );
}

/// D16 with MOD-4 D198: the cursor on the second entry stays on it across a poll that changed the
/// rows.
#[tokio::test]
async fn the_runs_pane_poll_keeps_the_cursor() {
    let store = MemStore::demo();
    store
        .create_step(NewRunStep {
            id: StepId::new(),
            run_id: ids::RUN_2,
            position: 1,
            attempt: 1,
            fanout_index: 0,
            phase_name: "plan".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("sonnet".to_owned()),
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("the second step lands");
    let mut harness = polled(store.clone()).await;
    down(&mut harness, TO_FEAT_3).await;
    sub_tab(&mut harness, 1);
    harness.key("J");
    let cursor_on = |frame: &str| {
        detail_pane(frame)
            .lines()
            .find(|line| line.contains('\u{25b8}'))
            .map(|line| line.contains("plan"))
    };
    let frame = harness.render();
    assert_eq!(
        (run_status(&frame).as_deref(), cursor_on(&frame)),
        (Some("queued"), Some(true)),
        "`J` put the cursor on the second step, `plan`:\n{frame}"
    );

    assert!(
        store
            .transition_run(
                ids::RUN_2,
                RunStatus::Queued,
                RunStatus::Running,
                demo_at(2, 9)
            )
            .await
            .expect("the run exists"),
        "a worker claims the run"
    );
    tick(&mut harness, TICKS_PER_POLL).await;
    let frame = harness.render();
    assert_eq!(
        (run_status(&frame).as_deref(), cursor_on(&frame)),
        (Some("running"), Some(true)),
        "the poll re-read the run and the cursor stayed on `plan`:\n{frame}"
    );
}

// MOD-42 plan D14: answering a relayed permission request from the Runs pane.
// ---------------------------------------------------------------------------------------------

/// The demo with `FEAT-3`'s queued run claimed on the demo box by `owner` for
/// [`MAX_LEASE_TTL`], and one request parked on its `prd` step, as a walk on another process
/// would have opened it.
async fn relayed_store(owner: uuid::Uuid) -> (MemStore, PermissionId) {
    let store = MemStore::demo();
    assert_eq!(
        store
            .claim_run(ids::RUN_2, ids::BOX, owner, demo_at(2, 9), MAX_LEASE_TTL)
            .await
            .expect("the claim reads"),
        Claim::Admitted,
        "`RUN_2` was queued on the demo box"
    );
    let id = store
        .open_permission(OpenPermission {
            id: PermissionId::new(),
            run_id: ids::RUN_2,
            run_step_id: ids::STEP_R2_PRD,
            session: RelaySessionId::new(),
            request_id: "req-1".to_owned(),
            tool_call_id: Some("call-1".to_owned()),
            summary: Some("execute: cargo test".to_owned()),
            options: vec![
                RelayOption {
                    id: "allow".to_owned(),
                    label: "Allow once".to_owned(),
                    kind: RelayOptionKind::AllowOnce,
                },
                RelayOption {
                    id: "reject".to_owned(),
                    label: "Reject once".to_owned(),
                    kind: RelayOptionKind::RejectOnce,
                },
            ],
            owner,
        })
        .await
        .expect("the owner parks the request");
    (store, id)
}

/// The Backlog over `store`, on `FEAT-3`'s Runs pane.
async fn on_feat_3_runs(store: MemStore) -> Harness {
    let mut harness = polled(store).await;
    down(&mut harness, TO_FEAT_3).await;
    sub_tab(&mut harness, 1);
    harness.drive().await;
    harness
}

/// MOD-43 M3 R1a (P-FC 6): `--demo`'s shape. A store worker loop over the demo's own
/// `MemStore`, as `--demo` starts one, beats the demo box as its `tui` executor before it
/// serves anything, so `FEAT-3`'s queued `RUN_2` reads as waiting on a seen TUI rather than
/// `⊗ no worker` over `tui on DESKTOP-HTUI never seen`. The store's clock is fixed, so the age
/// is too. The harness serves inline and runs no loop, so the loop here is the beat.
#[tokio::test]
async fn demo_queued_run_reads_its_own_box_seen() {
    let store =
        MemStore::demo().with_clock(Arc::new(htui_core::clock::TestClock::at(demo_at(2, 10))));
    let (req_tx, req_rx) = tokio::sync::mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = tokio::sync::mpsc::unbounded_channel();
    let worker = htui::store_worker::spawn(
        htui_store::Started::detached(Backend::memory(store.clone())),
        req_rx,
        rep_tx,
    );
    req_tx
        .send(htui::store_worker::RequestEnvelope {
            seq: 0,
            origin: htui::store_worker::Origin::App,
            request: StoreRequest::StoreState,
        })
        .expect("the worker is alive");
    rep_rx
        .recv()
        .await
        .expect("the worker answers after its first beat");
    drop(req_tx);
    worker.await.expect("the worker stops with its channel");

    let mut harness = on_feat_3_runs(store).await;
    let frame = harness.render();
    let pane = detail_pane(&frame);
    assert!(
        pane.contains("tui on DESKTOP-HTUI seen"),
        "RUN_2 waits on the demo's own TUI:\n{frame}"
    );
    assert!(
        !pane.contains("no worker") && !pane.contains("never seen"),
        "the demo does not warn about its own box:\n{frame}"
    );
    insta::assert_snapshot!("runs_demo_queued_seen", frame);
}

/// D14: the step's pending request is drawn under it: the scrubbed summary and the strip.
#[tokio::test]
async fn runs_pane_shows_a_pending_permission() {
    let (store, _) = relayed_store(uuid::Uuid::new_v4()).await;
    let mut harness = on_feat_3_runs(store).await;
    let frame = harness.render();
    let pane = detail_pane(&frame);
    assert!(
        pane.contains("asks: execute: cargo test"),
        "the summary is shown:\n{frame}"
    );
    assert!(
        pane.contains(" 1  Allow once   2  Reject once"),
        "and the strip:\n{frame}"
    );
    assert_eq!(harness.app().status, None);
    insta::assert_snapshot!("runs_pending_permission", frame);
}

/// D3, D14: a digit answers through the store, and the re-read drops the answered request.
#[tokio::test]
async fn a_digit_on_the_runs_pane_answers_through_the_store() {
    let (store, id) = relayed_store(uuid::Uuid::new_v4()).await;
    let mut harness = on_feat_3_runs(store.clone()).await;
    assert!(harness.render().contains(" 1  Allow once"));

    harness.key("1");
    harness.drive().await;
    let rows = store.relay_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, id);
    assert_eq!(rows[0].status, PermissionStatus::Answered);
    assert_eq!(rows[0].option_id.as_deref(), Some("allow"));
    assert_eq!(rows[0].answered_by, Some(ids::USER));
    assert_eq!(rows[0].answered_box, Some(ids::BOX));
    assert_eq!(harness.app().status, None, "nothing failed");
    let frame = harness.render();
    assert!(
        !frame.contains(" 1  Allow once") && !frame.contains("asks:"),
        "the re-read dropped the strip:\n{frame}"
    );
}

/// D3, B-13: an answer the store refuses puts the refusal's sentence on the status line.
#[tokio::test]
async fn a_refused_answer_lands_on_the_status_line() {
    let owner = uuid::Uuid::new_v4();
    let (store, _) = relayed_store(owner).await;
    let mut harness = on_feat_3_runs(store.clone()).await;
    assert!(
        harness.render().contains(" 1  Allow once"),
        "the strip is up"
    );

    assert!(
        store
            .release_lease(ids::RUN_2, owner)
            .await
            .expect("the run exists"),
        "the executor lets go of the run"
    );
    harness.key("1");
    harness.drive().await;
    assert_eq!(
        harness.app().status,
        Some(format!("answer_permission: {EXECUTOR_GONE}")),
        "the refusal's own sentence, under the request's name"
    );
    assert_eq!(store.relay_rows()[0].status, PermissionStatus::Pending);
}

/// D14, OQ-4: offline the relay read is an empty view, so the Runs pane's every refresh raises
/// nothing; an answer, the one write, is refused onto the status line.
///
/// The mirror holds no item (`seed_mirror` writes the hierarchy and the registry only), so the
/// read is dispatched as the pane sends it, the `testkit.rs` pattern for the Runs pane's reads.
#[tokio::test]
async fn offline_the_runs_pane_asks_for_no_error() {
    // `App::start` issues `ConnectionInfo`, which over a non-`Memory` backend reaches the OS
    // keyring without this guard.
    let _keyring = htui_store::testkit::mock_keyring().await;
    // The mirror outlives the harness: dropping the directory deletes it mid-test.
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = CacheStore::open(root.path(), "runs-relay-offline", PgStore::schema_version())
        .await
        .expect("a fresh mirror");
    htui_store::testkit::seed_mirror(&cache, &htui_core::fixtures::demo_data())
        .await
        .expect("the mirror is seeded");
    let mut harness = Harness::over_backend(Backend::Offline {
        cache,
        since: Some(Utc::now()),
    })
    .with_tab(Box::new(BacklogTab::new()))
    // `offline · 3s` would age between the render and the next tick.
    .with_store_state("offline \u{b7} 0s", None);
    harness.drive().await;
    assert_eq!(harness.app().status, None, "the shell started clean");

    harness.app().update(Action::Store(StoreRequest::RelayView {
        item: ids::HTUI_FEAT_3,
    }));
    harness.drive().await;
    assert_eq!(
        harness.app().status,
        None,
        "the empty relay view raised nothing"
    );

    harness
        .app()
        .update(Action::Store(StoreRequest::AnswerPermission {
            permission: PermissionId::new(),
            option_id: "allow".to_owned(),
        }));
    harness.drive().await;
    let status = harness.app().status.clone().unwrap_or_default();
    assert!(
        status.starts_with("answer_permission: ") && status.ends_with(DATABASE_UNREACHABLE),
        "an answer offline is refused before anything is sent: {status:?}"
    );

    // MOD-70 D13: so is a follow-up, the other relay write.
    harness.app().update(Action::Store(StoreRequest::FollowUp {
        step: ids::STEP_R2_PRD,
        text: FollowUpText::new(FOLLOW_UP.to_owned()).expect("plain prose is a follow-up"),
    }));
    harness.drive().await;
    let status = harness.app().status.clone().unwrap_or_default();
    assert!(
        status.starts_with("follow_up: ") && status.ends_with(DATABASE_UNREACHABLE),
        "a follow-up offline is refused before anything is sent: {status:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// MOD-70 plan D13, D14: a typed follow-up for a running engine step, from the Runs pane.
// ---------------------------------------------------------------------------------------------

/// The follow-up every case below types.
const FOLLOW_UP: &str = "use the smaller fixture";

/// The demo with `FEAT-3`'s queued run claimed on the demo box by `owner` for
/// [`MAX_LEASE_TTL`], its `prd` step running and that step's follow-up window open under a fresh
/// session, as a walk on another process would have opened it. Answers the session.
///
/// The store's clock stands an hour after the claim (MOD-43 M3 P12): the Runs pane's liveness
/// line measures from it, so a wall clock would make its age, and the snapshots, move each day.
async fn following_store(owner: uuid::Uuid) -> (MemStore, RelaySessionId) {
    let store =
        MemStore::demo().with_clock(Arc::new(htui_core::clock::TestClock::at(demo_at(2, 10))));
    assert_eq!(
        store
            .claim_run(ids::RUN_2, ids::BOX, owner, demo_at(2, 9), MAX_LEASE_TTL)
            .await
            .expect("the claim reads"),
        Claim::Admitted,
        "`RUN_2` was queued on the demo box"
    );
    assert!(
        store
            .transition_step(
                ids::STEP_R2_PRD,
                StepStatus::Pending,
                StepStatus::Running,
                demo_at(2, 9),
            )
            .await
            .expect("the step exists"),
        "`prd` starts"
    );
    let session = RelaySessionId::new();
    assert!(
        store
            .open_follow_ups(ids::RUN_2, ids::STEP_R2_PRD, session, owner)
            .await
            .expect("the step is the run's"),
        "the owner opens the window"
    );
    (store, session)
}

/// D13, D14: `i`, the text and `Enter` queue a follow-up through the store; the re-read draws it.
#[tokio::test]
async fn i_on_the_runs_pane_queues_a_follow_up_through_the_store() {
    let (store, _) = following_store(uuid::Uuid::new_v4()).await;
    let mut harness = on_feat_3_runs(store.clone()).await;

    harness.key("i");
    harness.paste(FOLLOW_UP);
    harness.key("Enter");
    harness.drive().await;
    let rows = store.follow_up_rows();
    assert_eq!(rows.len(), 1, "one row: {rows:?}");
    let (view, text_stored) = &rows[0];
    assert_eq!(view.run_id, ids::RUN_2);
    assert_eq!(view.run_step_id, ids::STEP_R2_PRD);
    assert_eq!(view.status, RunCommandStatus::Pending);
    assert!(
        *text_stored,
        "a pending row keeps its text until it is taken"
    );
    assert_eq!(harness.app().status, None, "nothing failed");
    let frame = harness.render();
    assert!(
        detail_pane(&frame).contains(FOLLOW_UP_QUEUED),
        "the re-read draws the queued line whole:\n{frame}"
    );
}

/// D3, D13: a follow-up the store refuses puts the refusal's sentence on the status line, under
/// the request's name, and writes nothing.
#[tokio::test]
async fn a_refused_follow_up_lands_on_the_status_line() {
    let (store, session) = following_store(uuid::Uuid::new_v4()).await;
    let mut harness = on_feat_3_runs(store.clone()).await;

    harness.key("i");
    harness.paste(FOLLOW_UP);
    assert_eq!(
        store
            .close_follow_ups(ids::STEP_R2_PRD, session, FOLLOW_UP_SESSION_ENDED)
            .await
            .expect("the close writes"),
        0,
        "the session ends with nothing queued"
    );
    harness.key("Enter");
    harness.drive().await;
    assert_eq!(
        harness.app().status,
        Some(format!("follow_up: {FOLLOW_UP_SESSION_ENDED}")),
        "the refusal's own sentence, under the request's name"
    );
    assert!(store.follow_up_rows().is_empty(), "nothing was written");
}

/// D14: the input under the list, its title, the text and the hint.
#[tokio::test]
async fn the_follow_up_input_renders_under_the_running_step() {
    let (store, _) = following_store(uuid::Uuid::new_v4()).await;
    let mut harness = on_feat_3_runs(store).await;
    harness.key("i");
    harness.paste(FOLLOW_UP);
    harness.drive().await;
    let frame = harness.render();
    let pane = detail_pane(&frame);
    assert!(
        pane.contains("follow-up for the running step:") && pane.contains(FOLLOW_UP),
        "the input is up:\n{frame}"
    );
    insta::assert_snapshot!("runs_follow_up_input", frame);
}

/// D14, B-7: a follow-up queued before the pane read the runs is drawn under its step.
#[tokio::test]
async fn a_queued_follow_up_renders_under_its_step() {
    let (store, _) = following_store(uuid::Uuid::new_v4()).await;
    let id = RunCommandId::new();
    assert_eq!(
        store
            .request_follow_up(NewFollowUp {
                id,
                run_step_id: ids::STEP_R2_PRD,
                text: FollowUpText::new(FOLLOW_UP.to_owned()).expect("plain prose"),
                issued_by: ids::USER,
                issued_box: ids::BOX,
            })
            .await
            .expect("the enqueue reads"),
        FollowUpRequest::Queued(id),
    );
    let mut harness = on_feat_3_runs(store).await;
    let frame = harness.render();
    assert!(
        detail_pane(&frame).contains(FOLLOW_UP_QUEUED),
        "the queued line:\n{frame}"
    );
    assert!(
        !frame.contains(FOLLOW_UP),
        "never the text (OQ-6):\n{frame}"
    );
    insta::assert_snapshot!("runs_follow_up_queued", frame);
}
