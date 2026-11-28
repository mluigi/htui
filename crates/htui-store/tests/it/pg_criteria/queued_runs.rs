//! The `queued_runs` topic of `pg_criteria`.

use super::*;

/// MOD-41 plan D9: an executor this build does not know never fails `BoxSettings`' decode, so
/// `claim_run`'s admission still reads the box's `max_concurrent_items`: with one slot, the
/// second claim is `SlotFull`.
#[tokio::test(flavor = "multi_thread")]
async fn claim_run_honours_the_limit_beside_an_unknown_executor() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    plant_box_settings(
        &db.pool,
        &serde_json::json!({"executor": 7, "max_concurrent_items": 1}),
    )
    .await;
    // Empty `repo_scope` on both, so only the slot count can refuse (hazard H-10).
    let mut queued = Vec::new();
    for item in [ids::HTUI_ANA_2, ids::HTUI_CLEAN_1] {
        queued.push(
            db.store
                .create_run(race_run(item))
                .await
                .expect("queue a graph run")
                .id,
        );
    }
    let [first, second] = queued[..] else {
        panic!("two runs were queued")
    };
    let at = Utc::now();
    let ttl = TimeDelta::minutes(5);
    assert_eq!(
        db.store
            .claim_run(first, ids::BOX, uuid::Uuid::now_v7(), at, ttl)
            .await
            .expect("the claim is answered"),
        Claim::Admitted,
        "the first run takes the one slot"
    );
    assert_eq!(
        db.store
            .claim_run(second, ids::BOX, uuid::Uuid::now_v7(), at, ttl)
            .await
            .expect("the claim is answered"),
        Claim::SlotFull {
            running: 1,
            limit: 1
        },
        "the unknown executor left `max_concurrent_items: 1` in force"
    );

    db.drop_db().await;
}

/// MOD-41 plan D11: `queued_runs_on_box` answers this box's `queued` runs alone, by
/// `(queued_at, id)`: not another box's queued run, not this box's running one. The `MemStore`
/// half is `queued_runs_on_box_lists_this_boxs_queued_runs_in_queue_order` in `store::mem`.
///
/// The second box is planted raw (no `WriteStore` method creates one), untyped so `.sqlx/` stays
/// where it is.
#[tokio::test(flavor = "multi_thread")]
async fn queued_runs_on_box_lists_this_boxs_queued_runs_in_queue_order() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let other = BoxId::new();
    sqlx::query(
        "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version) \
         VALUES ($1, (SELECT id FROM app_user ORDER BY created_at, id LIMIT 1), 'elsewhere', \
                 'linux', '', 'x86_64', '0.0.0')",
    )
    .bind(other.as_uuid())
    .execute(&db.pool)
    .await
    .expect("plant the second box");

    // The fixture already queues a run on this box, stamped at the fixture's clock: it leads.
    let fixture = db
        .store
        .queued_runs_on_box(ids::BOX)
        .await
        .expect("the read is answered");
    let early = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    assert!(
        fixture.iter().all(|(_, at)| *at < early),
        "the fixture's queued runs predate this case's, got {fixture:?}"
    );
    let late = early + TimeDelta::seconds(1);
    let queue = |id: RunId, title: &'static str, target: BoxId, queued_at: DateTime<Utc>| {
        let store = &db.store;
        async move {
            let item = store
                .mint_item(race_item(ids::KIND_HTUI_FEAT, title))
                .await
                .expect("the mint lands")
                .id;
            store
                .create_run(NewRun {
                    id,
                    target_box_id: target,
                    queued_at,
                    ..race_run(item)
                })
                .await
                .expect("the run is queued")
                .id
        }
    };
    // The tied pair is inserted larger id first, so heap order disagrees with `id` order and only
    // the `id` tie-break puts the smaller one first.
    let (first, second) = {
        let (a, b) = (RunId::new(), RunId::new());
        if a < b { (a, b) } else { (b, a) }
    };
    let running = queue(RunId::new(), "running on this box", ids::BOX, early).await;
    let last = queue(RunId::new(), "queued last", ids::BOX, late).await;
    queue(second, "queued first, tied, larger id", ids::BOX, early).await;
    queue(first, "queued first, tied, smaller id", ids::BOX, early).await;
    let _theirs = queue(RunId::new(), "queued on another box", other, early).await;
    assert_eq!(
        db.store
            .claim_run(
                running,
                ids::BOX,
                uuid::Uuid::now_v7(),
                Utc::now(),
                TimeDelta::minutes(5)
            )
            .await
            .expect("the claim is answered"),
        Claim::Admitted,
        "one run on this box is running, not queued"
    );

    let mut expected = fixture;
    expected.extend([(first, early), (second, early), (last, late)]);
    assert_eq!(
        db.store
            .queued_runs_on_box(ids::BOX)
            .await
            .expect("the read is answered"),
        expected,
        "this box's queued runs, the fixture's then this case's three, by `(queued_at, id)`"
    );

    db.drop_db().await;
}

/// MOD-130 M3 T3 (D8, P5): `queued_runs_on_box` answers the queued runs `box_id` drives,
/// `COALESCE(executing_box_id, target_box_id)`: a child-box run the machine drives is the
/// machine's, not the child's; a run of another machine with no driver (MOD-43's shape) is that
/// machine's, not this one's; a local run is this box's. The `MemStore` half is
/// `queued_runs_on_box_lists_the_runs_this_box_drives` in `store::mem`.
///
/// The second machine is planted raw (no `WriteStore` method creates one), untyped so `.sqlx/`
/// stays where it is.
#[tokio::test(flavor = "multi_thread")]
async fn queued_runs_on_box_lists_the_runs_this_box_drives() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let other = BoxId::new();
    sqlx::query(
        "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version) \
         VALUES ($1, (SELECT id FROM app_user ORDER BY created_at, id LIMIT 1), 'elsewhere', \
                 'linux', '', 'x86_64', '0.0.0')",
    )
    .bind(other.as_uuid())
    .execute(&db.pool)
    .await
    .expect("plant the second machine");
    let child = child_box_of_the_fixture(&db.store, "driven-child").await;

    let queue = |title: &'static str, target: BoxId, driver: Option<BoxId>| {
        let store = &db.store;
        async move {
            let item = store
                .mint_item(race_item(ids::KIND_HTUI_FEAT, title))
                .await
                .expect("the mint lands")
                .id;
            store
                .create_run(NewRun {
                    target_box_id: target,
                    executing_box_id: driver,
                    ..race_run(item)
                })
                .await
                .expect("the run is queued")
                .id
        }
    };
    let driven = queue("driven here, works on the child", child, Some(ids::BOX)).await;
    let theirs = queue("another machine's, no driver", other, None).await;
    let local = queue("local to this box", ids::BOX, None).await;

    let listed = |box_id: BoxId| {
        let store = &db.store;
        async move {
            store
                .queued_runs_on_box(box_id)
                .await
                .expect("the read is answered")
                .into_iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        }
    };
    let here = listed(ids::BOX).await;
    assert!(
        here.contains(&driven),
        "the machine drives the child-box run"
    );
    assert!(here.contains(&local), "a local run is this box's");
    assert!(
        !here.contains(&theirs),
        "another machine's run is not this box's"
    );
    assert_eq!(listed(child).await, [], "the child drives nothing");
    assert_eq!(
        listed(other).await,
        [theirs],
        "no driver: its target box drives it"
    );

    db.drop_db().await;
}

/// MOD-125 M2 D8: `queued_runs_on_box` leaves out the queued runs of a stopped workspace, keeps
/// a run without a workspace, and lists the held run again once the workspace resumes. The
/// `MemStore` half is `queued_runs_on_box_skips_a_stopped_workspaces_runs` in `store::mem`.
#[tokio::test(flavor = "multi_thread")]
async fn queued_runs_on_box_skips_a_stopped_workspaces_runs() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let workspace = db
        .store
        .create_workspace(NewWorkspace {
            id: WorkspaceId::new(),
            slug: "held".to_owned(),
            name: "Held".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the workspace is created")
        .id;
    // The fixture already queues a run on this box (of another workspace): it leads.
    let fixture = db
        .store
        .queued_runs_on_box(ids::BOX)
        .await
        .expect("the read is answered");
    let early = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let late = early + TimeDelta::seconds(1);
    let mut queued = Vec::new();
    for (title, scoped, queued_at) in [
        ("queued in the workspace", Some(workspace), early),
        ("queued without a workspace", None, late),
    ] {
        let item = db
            .store
            .mint_item(race_item(ids::KIND_HTUI_FEAT, title))
            .await
            .expect("the mint lands")
            .id;
        let run = db
            .store
            .create_run(NewRun {
                workspace_id: scoped,
                queued_at,
                ..race_run(item)
            })
            .await
            .expect("the run is queued")
            .id;
        queued.push((run, queued_at));
    }
    let [scoped, unscoped] = queued[..] else {
        panic!("two runs were queued")
    };
    let both = [fixture.clone(), vec![scoped, unscoped]].concat();
    let read = || async {
        db.store
            .queued_runs_on_box(ids::BOX)
            .await
            .expect("the read is answered")
    };
    assert_eq!(
        read().await,
        both,
        "control: both runs are queued on the box"
    );

    db.store
        .stop_workspace(workspace, StopMode::Graceful, ids::USER, Utc::now())
        .await
        .expect("the stop is recorded");
    assert_eq!(
        read().await,
        [fixture.clone(), vec![unscoped]].concat(),
        "the stopped workspace's queued run is left out; the unscoped one stays"
    );

    assert!(
        db.store
            .resume_workspace(workspace)
            .await
            .expect("the resume is answered"),
        "the workspace resumes"
    );
    assert_eq!(
        read().await,
        both,
        "the held run is listed again after the resume"
    );

    db.drop_db().await;
}
