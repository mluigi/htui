//! The activity feed: per-user reads, run-finished events and the event clock.

use super::*;

/// MOD-122 M3 plan D5: the feed reads this user's events only, and an event belongs to its
/// row's user (`item.created_by` here), never to whoever wrote. The generic half is the
/// conformance case `paging`.
#[tokio::test]
async fn activity_reads_only_this_users_events() {
    let store = MemStore::demo();
    let other = UserId::new();
    store.write(|state| {
        let mut row = state.users[&ids::USER].clone();
        row.id = other;
        row.name = "someone-else".to_owned();
        row.created_at += TimeDelta::days(1);
        state.users.insert(other, row);
        state
            .items
            .get_mut(&ids::HTUI_ANA_2)
            .expect("the fixture item")
            .created_by = other;
    });
    for item in [ids::HTUI_ANA_2, ids::HTUI_FEAT_3] {
        assert!(
            store
                .transition(item, Status::Open, Status::Blocked)
                .await
                .expect("open -> blocked")
        );
    }
    assert_eq!(
        store.read(|state| {
            state
                .activity
                .iter()
                .map(|row| (row.user_id, row.event.item))
                .collect::<Vec<_>>()
        }),
        [
            (other, Some(ids::HTUI_ANA_2)),
            (ids::USER, Some(ids::HTUI_FEAT_3))
        ],
        "each event is its item creator's"
    );
    let page = store.activity(None, ACTIVITY_PAGE).await.expect("reads");
    assert_eq!(
        page.events
            .iter()
            .map(|event| event.item)
            .collect::<Vec<_>>(),
        [Some(ids::HTUI_FEAT_3)],
        "another user's event is not read"
    );
    assert_eq!(page.pinned, page.events, "nor pinned");
}

/// MOD-122 M3 plan D3: a graph run done over a `closed` item is `run_finished`. No product
/// write reaches it (close-out refuses an item with a live run), so the item is closed by hand.
#[tokio::test]
async fn a_graph_run_done_over_a_closed_item_is_run_finished() {
    let store = MemStore::demo();
    store.write(|state| {
        state
            .items
            .get_mut(&ids::HTUI_FEAT_1)
            .expect("the fixture item")
            .status = Status::Closed;
    });
    store
        .finish_run(ids::RUN_4, RunStatus::Done, None, Utc::now())
        .await
        .expect("the running run finishes");
    let page = store.activity(None, ACTIVITY_PAGE).await.expect("reads");
    assert_eq!(
        page.events
            .iter()
            .map(|event| (event.kind, event.run, event.item))
            .collect::<Vec<_>>(),
        [(
            ActivityKind::RunFinished,
            Some(ids::RUN_4),
            Some(ids::HTUI_FEAT_1)
        )]
    );
}

/// MOD-122 M3 plan D7: a workspace delete clears `workspace` on every event of that workspace,
/// whatever its kind, and leaves its other references.
#[tokio::test]
async fn delete_workspace_clears_the_workspace_of_every_event() {
    let store = MemStore::demo();
    let at = Utc::now();
    assert!(
        store
            .transition(ids::VULKAN_FEAT_1, Status::Open, Status::Blocked)
            .await
            .expect("open -> blocked")
    );
    store
        .fail_run(ids::RUN_8, "verify failed", at)
        .await
        .expect("the stopped run fails");
    let before = store.activity(None, ACTIVITY_PAGE).await.expect("reads");
    assert_eq!(
        before
            .events
            .iter()
            .map(|event| (event.kind, event.workspace))
            .collect::<Vec<_>>(),
        [
            (ActivityKind::Unblock, Some(ids::WORKSPACE_GRAPHICS)),
            (ActivityKind::RunFailed, Some(ids::WORKSPACE_GRAPHICS)),
        ],
        "plan D5: the run's recorded workspace"
    );
    store
        .delete_workspace(ids::WORKSPACE_GRAPHICS)
        .await
        .expect("the workspace goes");
    let after = store.activity(None, ACTIVITY_PAGE).await.expect("reads");
    let cleared: Vec<ActivityEvent> = before
        .events
        .iter()
        .map(|event| ActivityEvent {
            workspace: None,
            ..event.clone()
        })
        .collect();
    assert_eq!(after.events, cleared);
}

/// MOD-122 M3 plan D1: `push_activity` seeds a row with the next id and this handle's clock,
/// on this store's user, through no transition.
#[tokio::test]
async fn push_activity_assigns_the_id_and_the_clock() {
    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let store = MemStore::demo().with_clock(Arc::new(TestClock::at(at)));
    let event = ActivityEvent {
        id: 0,
        at: at - TimeDelta::days(1),
        kind: ActivityKind::RunStarted,
        workspace: Some(ids::WORKSPACE_PLATFORM),
        project: Some(ids::PROJECT_HTUI),
        project_slug: "htui".to_owned(),
        item: Some(ids::HTUI_FEAT_3),
        item_key: Some("FEAT-3".to_owned()),
        run: Some(ids::RUN_2),
        chat: false,
        step: None,
        step_name: None,
        permission: None,
        text: String::new(),
    };
    assert_eq!(store.push_activity(event.clone()), 1);
    assert_eq!(store.push_activity(event.clone()), 2);
    let page = store.activity(None, ACTIVITY_PAGE).await.expect("reads");
    assert_eq!(
        page.events,
        [1, 2].map(|id| ActivityEvent {
            id,
            at,
            ..event.clone()
        })
    );
    assert_eq!(page.pinned, Vec::new(), "a plain event is never pinned");
}
