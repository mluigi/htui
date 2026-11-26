//! Queued runs per box, claim refusals and the lease refresh.

use super::*;

/// MOD-41 plan D11: `queued_runs_on_box` answers this box's `queued` runs alone, by
/// `(queued_at, id)`: not another box's queued run, not this box's running one. The Postgres
/// half is `pg_criteria.rs::queued_runs_on_box_lists_this_boxs_queued_runs_in_queue_order`.
#[tokio::test]
async fn queued_runs_on_box_lists_this_boxs_queued_runs_in_queue_order() {
    let mut data = crate::fixtures::demo_data();
    let mut elsewhere = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    let other = BoxId::new();
    elsewhere.id = other;
    elsewhere.hostname = "ELSEWHERE".to_owned();
    data.boxes.push(elsewhere);
    let store = MemStore::from_demo(data);

    // The fixture already queues a run on this box, stamped at the fixture's clock: it leads.
    let fixture = store
        .queued_runs_on_box(ids::BOX)
        .await
        .expect("the read is answered");
    // Truncated as the store keeps it, since `expected` compares it with the read-back.
    let early = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    assert!(
        fixture.iter().all(|(_, at)| *at < early),
        "the fixture's queued runs predate this case's, got {fixture:?}"
    );
    let late = early + TimeDelta::seconds(1);
    let queue = |id: RunId, title: &'static str, target: BoxId, queued_at| {
        let store = &store;
        async move {
            let item = store
                .mint_item(NewItem {
                    id: ItemId::new(),
                    project_id: ids::PROJECT_HTUI,
                    kind_id: ids::KIND_HTUI_FEAT,
                    title: title.to_owned(),
                    body: String::new(),
                    required_tags: Vec::new(),
                    touched_paths: Vec::new(),
                    priority: 0,
                    step_graph_id: None,
                    target_id: None,
                    created_by: ids::USER,
                    box_id: Some(ids::BOX),
                })
                .await
                .expect("the mint lands")
                .id;
            store
                .create_run(NewRun {
                    id,
                    target_box_id: target,
                    queued_at,
                    ..graph_run(item, ids::PROJECT_HTUI, Vec::new())
                })
                .await
                .expect("the run is queued")
                .id
        }
    };
    // The tied pair is inserted larger id first, so insertion order disagrees with `id` order
    // and only the `id` tie-break puts the smaller one first.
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
        store
            .claim_run(
                running,
                ids::BOX,
                Uuid::now_v7(),
                early,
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
        store
            .queued_runs_on_box(ids::BOX)
            .await
            .expect("the read is answered"),
        expected,
        "this box's queued runs, the fixture's then this case's three, by `(queued_at, id)`"
    );
}

/// MOD-130 M3 T3 (D8, P5): `queued_runs_on_box` answers the queued runs `box_id` drives,
/// `COALESCE(executing_box_id, target_box_id)`: a child-box run the machine drives is the
/// machine's, not the child's; a run of another machine with no driver (MOD-43's shape) is
/// that machine's, not this one's; a local run is this box's. The Postgres half is
/// `pg_criteria.rs::queued_runs_on_box_lists_the_runs_this_box_drives`.
#[tokio::test]
async fn queued_runs_on_box_lists_the_runs_this_box_drives() {
    let mut data = crate::fixtures::demo_data();
    let mut elsewhere = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    let other = BoxId::new();
    elsewhere.id = other;
    elsewhere.hostname = "ELSEWHERE".to_owned();
    data.boxes.push(elsewhere);
    let store = MemStore::from_demo(data);
    let child = child_box_of_the_fixture(&store, "driven-child").await;

    let queue = |title: &'static str, target: BoxId, driver: Option<BoxId>| {
        let store = &store;
        async move {
            let item = store
                .mint_item(NewItem {
                    id: ItemId::new(),
                    project_id: ids::PROJECT_HTUI,
                    kind_id: ids::KIND_HTUI_FEAT,
                    title: title.to_owned(),
                    body: String::new(),
                    required_tags: Vec::new(),
                    touched_paths: Vec::new(),
                    priority: 0,
                    step_graph_id: None,
                    target_id: None,
                    created_by: ids::USER,
                    box_id: Some(ids::BOX),
                })
                .await
                .expect("the mint lands")
                .id;
            store
                .create_run(NewRun {
                    target_box_id: target,
                    executing_box_id: driver,
                    ..graph_run(item, ids::PROJECT_HTUI, Vec::new())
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
        let store = &store;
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
}

/// MOD-125 M2 D8: `queued_runs_on_box` leaves out the queued runs of a stopped workspace (they
/// hold no slot and cannot be claimed until the resume), keeps a run without a workspace, and
/// lists the held run again once the workspace resumes. The Postgres half is
/// `pg_criteria.rs::queued_runs_on_box_skips_a_stopped_workspaces_runs`.
#[tokio::test]
async fn queued_runs_on_box_skips_a_stopped_workspaces_runs() {
    let store = MemStore::demo();
    let workspace = store
        .create_workspace(crate::model::NewWorkspace {
            id: crate::model::WorkspaceId::new(),
            slug: "held".to_owned(),
            name: "Held".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the workspace is created")
        .id;
    // The fixture already queues a run on this box (of another workspace): it leads.
    let fixture = store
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
        let item = store
            .mint_item(NewItem {
                id: ItemId::new(),
                project_id: ids::PROJECT_HTUI,
                kind_id: ids::KIND_HTUI_FEAT,
                title: title.to_owned(),
                body: String::new(),
                required_tags: Vec::new(),
                touched_paths: Vec::new(),
                priority: 0,
                step_graph_id: None,
                target_id: None,
                created_by: ids::USER,
                box_id: Some(ids::BOX),
            })
            .await
            .expect("the mint lands")
            .id;
        let run = store
            .create_run(NewRun {
                workspace_id: scoped,
                queued_at,
                ..graph_run(item, ids::PROJECT_HTUI, Vec::new())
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
        store
            .queued_runs_on_box(ids::BOX)
            .await
            .expect("the read is answered")
    };
    assert_eq!(
        read().await,
        both,
        "control: both runs are queued on the box"
    );

    store
        .stop_workspace(
            workspace,
            crate::model::StopMode::Graceful,
            ids::USER,
            Utc::now(),
        )
        .await
        .expect("the stop is recorded");
    assert_eq!(
        read().await,
        [fixture.clone(), vec![unscoped]].concat(),
        "the stopped workspace's queued run is left out; the unscoped one stays"
    );

    assert!(
        store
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
}

/// ANA-2 §4.7's admission: the repo-scope overlap refuses before the slot count does, and the
/// slot count is `box.settings.max_concurrent_items`.
#[tokio::test]
async fn claim_run_refuses_an_overlapping_scope_and_a_full_box() {
    // MOD-40 plan D10: the lease is this handle's clock plus the TTL, so the case clocks its
    // handle and reads `at` from it (truncated, as every clock is).
    let clock = TestClock::at(Utc::now());
    let at = clock.now();
    let store = MemStore::demo().with_clock(Arc::new(clock.clone()));
    let repo = a_repo(&store, "core").await;
    let owner = Uuid::now_v7();
    let ttl = TimeDelta::minutes(5);
    let until = at + ttl;

    let queue = |item, project, scope: Vec<RepoId>| {
        let store = &store;
        async move {
            store
                .create_run(graph_run(item, project, scope))
                .await
                .expect("the run is queued")
                .id
        }
    };
    let first = queue(ids::HTUI_ANA_2, ids::PROJECT_HTUI, vec![repo]).await;
    let second = queue(ids::HTUI_CLEAN_1, ids::PROJECT_HTUI, vec![repo]).await;
    let third = queue(ids::AGY_FEAT_1, ids::PROJECT_AGY, Vec::new()).await;
    let fourth = queue(ids::AGY_FIX_1, ids::PROJECT_AGY, Vec::new()).await;

    assert_eq!(
        store
            .claim_run(first, ids::BOX, owner, at, ttl)
            .await
            .expect("the claim is answered"),
        Claim::Admitted,
        "the first run is admitted"
    );
    let claimed = store
        .run(first)
        .await
        .expect("the run reads back")
        .expect("it exists");
    assert_eq!(claimed.status, RunStatus::Running);
    assert_eq!(claimed.executing_box_id, Some(ids::BOX));
    assert_eq!(claimed.started_at, Some(at), "`at` is the caller's clock");
    assert_eq!(claimed.lease_box_id, Some(ids::BOX));
    assert_eq!(claimed.lease_expires_at, Some(until));
    assert_eq!(
        store
            .item(ids::HTUI_ANA_2)
            .await
            .expect("the item reads back")
            .expect("it exists")
            .status,
        Status::Open,
        "MOD-144: the claim does not write the item"
    );

    assert_eq!(
        store
            .claim_run(second, ids::BOX, owner, at, ttl)
            .await
            .expect("the claim is answered"),
        Claim::Overlaps {
            with: first,
            rule: OverlapRule::NotIsolated
        },
        "an overlapping repo_scope is refused while one slot is still free"
    );
    assert_eq!(
        store
            .run(second)
            .await
            .expect("the run reads back")
            .expect("it exists")
            .status,
        RunStatus::Queued,
        "a refused claim writes nothing"
    );

    assert_eq!(
        store
            .claim_run(third, ids::BOX, owner, at, ttl)
            .await
            .expect("the claim is answered"),
        Claim::Admitted,
        "an empty scope overlaps nothing"
    );
    assert_eq!(
        store
            .claim_run(fourth, ids::BOX, owner, at, ttl)
            .await
            .expect("the claim is answered"),
        Claim::SlotFull {
            running: 2,
            limit: 2
        },
        "`max_concurrent_items` is 2 on the fixture box"
    );
    assert_eq!(
        store
            .claim_run(first, ids::BOX, owner, at, ttl)
            .await
            .expect("the claim is answered"),
        Claim::NotClaimable,
        "a run that is not queued is not claimable"
    );

    assert!(
        matches!(
            store.claim_run(second, BoxId::new(), owner, at, ttl).await,
            Err(StoreError::NotFound { entity: "box", .. })
        ),
        "the box is looked up after the run"
    );
    assert!(
        matches!(
            store
                .claim_run(RunId::new(), BoxId::new(), owner, at, ttl)
                .await,
            Err(StoreError::NotFound { entity: "run", .. })
        ),
        "the run is looked up first"
    );
    assert_eq!(
        store
            .active_runs_on_box(ids::BOX)
            .await
            .expect("the count is answered"),
        2,
        "two runs hold the box"
    );
}

/// R-ORCH-10's claim-time check (MOD-7 milestone 3, D80, D81) and MOD-58 plan D3: a run aimed
/// at another box is `NotClaimable` even when its item needs a tag the claiming box lacks, and
/// the refusal writes nothing. Claimability is decided before the tag check, so an armed tag
/// rule never gets a turn.
#[tokio::test]
async fn a_missing_tags_run_aimed_at_another_box_is_not_claimable() {
    let store = MemStore::demo();
    // A real second box row, because `create_run` looks `target_box_id` up in `state.boxes`
    // and refuses a run whose box is missing. A clone of the fixture's, so it carries the
    // probed and declared tags a real registration leaves behind, and a hostname of its own.
    // Neither of those is load-bearing: the rule reads the *claiming* box's tags, and that is
    // `ids::BOX` either way.
    let other = BoxId::new();
    let mut elsewhere = store
        .box_row(ids::BOX)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture box");
    elsewhere.id = other;
    elsewhere.hostname = "elsewhere".to_owned();
    store.write(|state| {
        state.boxes.insert(other, elsewhere);
    });

    let item = store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: "needs a GPU toolchain".to_owned(),
            body: String::new(),
            required_tags: vec!["cuda".to_owned()],
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("the mint lands")
        .id;
    assert_eq!(
        store
            .missing_tags(item, ids::BOX)
            .await
            .expect("the tags read back"),
        vec!["cuda".to_owned()],
        "the tag rule is armed: the claiming box probes rust/msvc/cmake and declares gpu"
    );
    let run = store
        .create_run(NewRun {
            target_box_id: other,
            ..graph_run(item, ids::PROJECT_HTUI, Vec::new())
        })
        .await
        .expect("the run is queued");
    assert_eq!(
        run.target_box_id, other,
        "the run is aimed at the second box, so this cannot pass by aiming at `ids::BOX`"
    );

    let at = Utc::now();
    let owner = Uuid::now_v7();
    assert_eq!(
        store
            .claim_run(run.id, ids::BOX, owner, at, TimeDelta::minutes(5))
            .await
            .expect("the claim is answered"),
        Claim::NotClaimable,
        "a run aimed at another box is not claimable, and that outranks the tag rule"
    );
    assert_eq!(
        store.run(run.id).await.expect("the run reads back"),
        Some(run.clone()),
        "the refusal wrote nothing to the run: not even the `MissingTags` failure row"
    );
    // `lease_owner` is not a `Run` field on this store, so the row comparison above cannot
    // see it: the refused branch has to be pinned through the CAS it would have gone through.
    assert!(
        !store
            .refresh_lease(run.id, owner, TimeDelta::minutes(5))
            .await
            .expect("the lease refresh is answered"),
        "the refusal took no lease"
    );
    assert_eq!(
        store
            .item(item)
            .await
            .expect("the item reads back")
            .expect("it exists")
            .status,
        Status::Open,
        "the refusal wrote nothing to the item either: it is not blocked"
    );
}

/// Blueprint D94, both of its arms: a run with no item — `item_id` is `NULL`, or the row it
/// names is gone — has no tags to check, so the tag check is never reached and the claim is
/// admitted. `claim_run` asks `items.get`, not `require_item`, mirroring the Postgres join that
/// finds no row.
///
/// Both arms are defensive pins on shapes the store cannot currently mint: `NewRun.item_id` is
/// a non-optional `ItemId` and there is no `delete_item` on the store, so no public call
/// reaches either one. A chat run is not a vehicle either — `start_chat_run` inserts at
/// `RunStatus::Running`, which is `NotClaimable` at the status half of the rule, so it never
/// reaches the tag query. What the case is for is a future writer that made `item_id`
/// nullable, or added a delete path.
///
/// It leans on the fixture box's `max_concurrent_items: 2`: the first arm's run is still
/// `running` on `ids::BOX` when the second claims, so only the second slot admits it.
#[tokio::test]
async fn a_run_with_no_item_is_never_refused_for_tags() {
    // MOD-40 plan D10: the lease is this handle's clock plus the TTL.
    let clock = TestClock::at(Utc::now());
    let at = clock.now();
    let store = MemStore::demo().with_clock(Arc::new(clock.clone()));
    let ttl = TimeDelta::minutes(5);
    let until = at + ttl;

    let run = store
        .create_run(graph_run(ids::HTUI_ANA_2, ids::PROJECT_HTUI, Vec::new()))
        .await
        .expect("the run is queued")
        .id;
    store.write(|state| {
        state.runs.get_mut(&run).expect("the run exists").item_id = None;
    });
    assert_eq!(
        store
            .claim_run(run, ids::BOX, Uuid::now_v7(), at, ttl)
            .await
            .expect("the claim is answered"),
        Claim::Admitted,
        "no item, no tags, no refusal: the tag check is skipped"
    );
    let claimed = store
        .run(run)
        .await
        .expect("the run reads back")
        .expect("it exists");
    assert_eq!(claimed.status, RunStatus::Running);
    assert_eq!(claimed.executing_box_id, Some(ids::BOX));
    assert_eq!(
        claimed.lease_expires_at,
        Some(until),
        "the admitted claim wrote the lease its TTL asked for"
    );

    // A second item of its own, so the two arms share no state.
    let orphan = store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: "its item is gone".to_owned(),
            body: String::new(),
            required_tags: vec!["cuda".to_owned()],
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("the mint lands")
        .id;
    let orphaned = store
        .create_run(graph_run(orphan, ids::PROJECT_HTUI, Vec::new()))
        .await
        .expect("the run is queued")
        .id;
    store.write(|state| {
        state.items.remove(&orphan);
    });
    assert_eq!(
        store
            .claim_run(orphaned, ids::BOX, Uuid::now_v7(), at, ttl)
            .await
            .expect("the claim is answered"),
        Claim::Admitted,
        "an item that is gone leaves no tags to refuse on; `items.get` is not `require_item`"
    );
    let claimed = store
        .run(orphaned)
        .await
        .expect("the run reads back")
        .expect("it exists");
    assert_eq!(claimed.status, RunStatus::Running);
    assert_eq!(claimed.executing_box_id, Some(ids::BOX));
}

/// ANA-2 §4.9: the heartbeat is a compare-and-set on `lease_owner`, and the sweep takes an
/// expired lease from whoever held it.
#[tokio::test]
async fn a_lease_refresh_is_a_cas_on_its_owner_and_the_sweep_adopts_it() {
    // MOD-40 plan D10: a lease is this handle's clock plus a TTL, so the case moves the
    // clock where it used to pass an instant, and asks for the TTL that lands on the old
    // expiry; every expiry below is the exact instant it was.
    let clock = TestClock::at(Utc::now());
    let at = clock.now();
    let store = MemStore::demo().with_clock(Arc::new(clock.clone()));
    let first_owner = Uuid::now_v7();
    let second_owner = Uuid::now_v7();
    let until = at + TimeDelta::minutes(5);

    let run = store
        .create_run(graph_run(ids::HTUI_ANA_2, ids::PROJECT_HTUI, Vec::new()))
        .await
        .expect("the run is queued")
        .id;
    assert_eq!(
        store
            .claim_run(run, ids::BOX, first_owner, at, until - at)
            .await
            .expect("the claim is answered"),
        Claim::Admitted
    );

    let extended = until + TimeDelta::minutes(5);
    assert!(
        store
            .refresh_lease(run, first_owner, extended - clock.now())
            .await
            .expect("the refresh is answered"),
        "the owner extends its own lease"
    );
    assert_eq!(
        store
            .run(run)
            .await
            .expect("the run reads back")
            .expect("it exists")
            .lease_expires_at,
        Some(extended)
    );
    assert!(
        !store
            .refresh_lease(
                run,
                second_owner,
                extended + TimeDelta::minutes(5) - clock.now()
            )
            .await
            .expect("the refresh is answered"),
        "a stranger's heartbeat is zero rows, which means abandon"
    );
    assert!(
        matches!(
            store
                .refresh_lease(RunId::new(), first_owner, extended - clock.now())
                .await,
            Err(StoreError::NotFound { entity: "run", .. })
        ),
        "an unknown run is NotFound"
    );

    let swept = extended + TimeDelta::minutes(5);
    clock.set(extended - TimeDelta::seconds(1));
    assert!(
        store
            .adopt_runs(ids::BOX, second_owner, swept - clock.now())
            .await
            .expect("the sweep is answered")
            .is_empty(),
        "a live lease is not abandoned"
    );
    clock.set(extended + TimeDelta::seconds(1));
    let adopted = store
        .adopt_runs(ids::BOX, second_owner, swept - clock.now())
        .await
        .expect("the sweep is answered");
    assert_eq!(
        adopted.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![run],
        "the expired lease is adopted"
    );
    assert_eq!(adopted[0].lease_expires_at, Some(swept));
    assert!(
        !store
            .refresh_lease(run, first_owner, swept - clock.now())
            .await
            .expect("the refresh is answered"),
        "the old owner has lost it"
    );
    assert!(
        store
            .refresh_lease(run, second_owner, swept - clock.now())
            .await
            .expect("the refresh is answered"),
        "the new owner holds it"
    );
    let later = swept + TimeDelta::minutes(5);
    clock.set(swept + TimeDelta::seconds(1));
    assert!(
        store
            .adopt_runs(ids::BOX, second_owner, later - clock.now())
            .await
            .expect("the sweep is answered")
            .is_empty(),
        "a process never adopts its own lease, even expired (plan D88)"
    );
    assert_eq!(
        store
            .adopt_runs(ids::BOX, first_owner, later - clock.now())
            .await
            .expect("the sweep is answered")
            .iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        vec![run],
        "but a stranger's sweep adopts it"
    );
    assert!(
        store
            .adopt_runs(BoxId::new(), second_owner, TimeDelta::zero())
            .await
            .expect("the sweep is answered")
            .is_empty(),
        "a box that does not exist adopts nothing"
    );
}
