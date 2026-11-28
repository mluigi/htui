//! The `refresh` topic of `cache`.

use super::*;

// ------------------------------------------------------------------------------------------------
// A pass mirrors the demo
// ------------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_pass_mirrors_the_demo_projects() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    // MOD-147 D1: the two workspaces' scope rows are projects too, and the store worker adds a
    // workspace's to the projects it hands the refresher, so "everything" names all five.
    let mut everything = all_projects();
    everything.extend([ids::PROJECT_SCOPE_PLATFORM, ids::PROJECT_SCOPE_GRAPHICS]);
    let report = run_pass(&db.pool, &cache, &everything, &settings(&db, 20))
        .await
        .expect("one pass");

    // Table by table, the mirror holds what Postgres holds.
    for table in [
        "app_user",
        "agent",
        "workspace",
        "workspace_project",
        "project",
        "repo",
        "item_kind",
        "item",
        "item_note",
        "document",
        "run",
        "run_step",
        "run_step_commit",
        "session_event",
        "requirement_spec",
        "requirement_area",
        "requirement",
    ] {
        assert_eq!(
            mirror_count(cache.pool(), table).await,
            common::count(&db.pool, table).await,
            "{table} row count"
        );
    }

    // The two tables 4.4 deliberately mirrors partially.
    assert_eq!(
        mirror_count(cache.pool(), "box").await,
        1,
        "the mirror holds the own box row and no other (4.4)"
    );
    let live_links: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM item_link WHERE deleted_at IS NULL")
            .fetch_one(&db.pool)
            .await
            .expect("count live links");
    assert_eq!(
        mirror_count(cache.pool(), "item_link").await,
        live_links,
        "a tombstone is a deletion in the mirror, not a row"
    );
    let live_citations: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM item_requirement WHERE deleted_at IS NULL")
            .fetch_one(&db.pool)
            .await
            .expect("count live citations");
    assert_eq!(
        mirror_count(cache.pool(), "item_requirement").await,
        live_citations,
        "a tombstoned citation is a deletion in the mirror too (MOD-38 plan D12)"
    );

    assert_eq!(
        report.tombstones, 2,
        "the fixture has one tombstoned link and one tombstoned citation"
    );
    assert_eq!(
        report.rows("agent"),
        3,
        "the unscoped registry rides the pass beside `app_user` (D32)"
    );
    assert!(report.rows("item") > 0, "items were mirrored");
    assert!(
        cache
            .meta()
            .await
            .expect("meta")
            .last_full_refresh_at
            .is_some(),
        "every cursor was zero, so the pass was a full pull"
    );

    teardown(db, &[&cache]).await;
}

/// `document` and `documents_of_kinds` over the mirror, against the reference store.
///
/// One of the three halves of [`mirror_reads_equal_the_reference_store`]'s milestone-9 additions.
/// Functions rather than three more blocks inline, so the case above stays readable at the length
/// the four new reads take it to; the assertions are that case's, and it is the only caller.
async fn documents_agree(cache: &CacheStore, mem: &MemStore) {
    for item in [
        ids::HTUI_ANA_1,
        ids::HTUI_FEAT_1,
        ids::HTUI_FEAT_3,
        ids::AGY_ANA_1,
        ids::AGY_FIX_1,
    ] {
        for kinds in [
            vec![],
            vec!["prd".to_owned(), "plan".to_owned()],
            vec!["plan".to_owned(), "prd".to_owned(), "missing".to_owned()],
            vec!["summary".to_owned()],
        ] {
            assert_eq!(
                cache
                    .documents_of_kinds(item, &kinds)
                    .await
                    .expect("cache documents_of_kinds"),
                mem.documents_of_kinds(item, &kinds)
                    .await
                    .expect("mem documents_of_kinds"),
                "documents_of_kinds({kinds:?}) of {item}"
            );
        }
        for head in mem.documents(item).await.expect("mem documents") {
            assert_eq!(
                cache.document(head.id).await.expect("cache document"),
                mem.document(head.id).await.expect("mem document"),
                "document {} of {item}, body and all",
                head.id
            );
        }
    }
    assert_eq!(
        cache
            .document(DocumentId::new())
            .await
            .expect("cache document of an unknown id"),
        None,
        "an id nothing has is None, not a default row"
    );
}

/// The amended §7.3 walk over the mirror, against the reference store: both bounds, every hop
/// count the contract admits.
///
/// `AGY_FIX_1` is the fixture's diamond root (blueprint C.4); the other two roots reach less or
/// nothing, which is an answer the two stores still have to agree on. `hops` runs to `3` because
/// the clamp to `1..=2` is a store's job and all three must clamp alike.
async fn upstream_agrees(cache: &CacheStore, mem: &MemStore, scope: &Scope) {
    for root in [ids::AGY_FIX_1, ids::HTUI_FEAT_2, ids::HTUI_CLEAN_1] {
        for bound in [
            PromptScope::from_scope(scope, ids::PROJECT_AGY),
            PromptScope::project_only(ids::PROJECT_AGY),
            PromptScope::project_only(ids::PROJECT_HTUI),
        ] {
            for hops in [0, 1, 2, 3] {
                assert_eq!(
                    cache
                        .upstream_summaries(root, hops, &bound)
                        .await
                        .expect("cache upstream_summaries"),
                    mem.upstream_summaries(root, hops, &bound)
                        .await
                        .expect("mem upstream_summaries"),
                    "upstream_summaries({root}, {hops}, {bound:?})"
                );
            }
        }
    }
}

/// `project` over the mirror, settings document included, against the reference store.
async fn projects_agree(cache: &CacheStore, mem: &MemStore) {
    for project in all_projects() {
        assert_eq!(
            cache.project(project).await.expect("cache project"),
            mem.project(project).await.expect("mem project"),
            "project {project}, settings document included"
        );
    }
    assert_eq!(
        cache
            .project(ProjectId::new())
            .await
            .expect("cache project of an unknown id"),
        None,
        "an id the mirror does not hold is None, not an error"
    );
}

#[tokio::test]
async fn mirror_reads_equal_the_reference_store() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");

    let mem = MemStore::demo();
    let scope = platform_scope().await;

    for filter in [
        ItemFilter::default(),
        ItemFilter {
            statuses: Some(vec![Status::Open]),
            ..ItemFilter::default()
        },
        ItemFilter {
            project_ids: Some(vec![ids::PROJECT_AGY]),
            ..ItemFilter::default()
        },
        ItemFilter {
            tags: Some(vec!["rust".to_owned()]),
            ..ItemFilter::default()
        },
        ItemFilter {
            ready: Some(true),
            ..ItemFilter::default()
        },
        ItemFilter {
            text: Some("scaffold".to_owned()),
            ..ItemFilter::default()
        },
        // `text` is a literal substring in every store, so a LIKE wildcard matches nothing.
        ItemFilter {
            text: Some("_".to_owned()),
            ..ItemFilter::default()
        },
        ItemFilter {
            text: Some("%".to_owned()),
            ..ItemFilter::default()
        },
        // MOD-144: the derived state and the not-ready half. `ItemSummary` equality covers
        // `latest_run_status`, so these are the mirror-against-MemStore drift guard.
        ItemFilter {
            ready: Some(false),
            ..ItemFilter::default()
        },
        ItemFilter {
            states: Some(vec![ItemState::Running, ItemState::Failed]),
            ..ItemFilter::default()
        },
    ]
    .into_iter()
    .chain(ItemState::ALL.iter().map(|state| ItemFilter {
        states: Some(vec![*state]),
        ..ItemFilter::default()
    })) {
        assert_eq!(
            cache.items(&scope, &filter).await.expect("cache items"),
            mem.items(&scope, &filter).await.expect("mem items"),
            "items for {filter:?}"
        );
    }

    for wildcard in ["_", "%", "%aff%", "sc_ffold"] {
        let filter = ItemFilter {
            text: Some(wildcard.to_owned()),
            ..ItemFilter::default()
        };
        assert!(
            cache
                .items(&scope, &filter)
                .await
                .expect("cache items")
                .is_empty(),
            "`{wildcard}` is a literal needle in the mirror too, so nothing matches"
        );
    }

    for item in [
        ids::HTUI_ANA_1,
        ids::HTUI_FEAT_1,
        ids::HTUI_FEAT_2,
        ids::HTUI_FEAT_3,
        ids::HTUI_CLEAN_1,
        ids::AGY_FEAT_1,
    ] {
        assert_eq!(
            cache.item(item).await.expect("cache item"),
            mem.item(item).await.expect("mem item"),
            "item {item}"
        );
        assert_eq!(
            canonical(cache.links(item, 2).await.expect("cache links")),
            canonical(mem.links(item, 2).await.expect("mem links")),
            "links of {item}"
        );
        assert_eq!(
            cache.documents(item).await.expect("cache documents"),
            mem.documents(item).await.expect("mem documents"),
            "documents of {item}"
        );
        assert_eq!(
            cache.notes(item).await.expect("cache notes"),
            mem.notes(item).await.expect("mem notes"),
            "notes of {item}"
        );
        assert_eq!(
            cache.runs(item).await.expect("cache runs"),
            mem.runs(item).await.expect("mem runs"),
            "runs of {item}"
        );
    }

    assert_eq!(
        cache
            .step_events(ids::STEP_PLAN)
            .await
            .expect("cache events"),
        mem.step_events(ids::STEP_PLAN).await.expect("mem events"),
        "the plan step replays identically"
    );
    assert_eq!(
        cache.workspaces().await.expect("cache workspaces"),
        mem.workspaces().await.expect("mem workspaces"),
    );
    assert_eq!(
        cache.projects(&scope).await.expect("cache projects"),
        mem.projects(&scope).await.expect("mem projects"),
    );
    assert_eq!(
        cache.active_runs(&scope).await.expect("cache active_runs"),
        mem.active_runs(&scope).await.expect("mem active_runs"),
    );
    assert_eq!(
        cache.box_info().await.expect("cache box_info"),
        mem.box_info().await.expect("mem box_info"),
    );

    // MOD-2 milestone 9's four additions. Every table they touch is mirrored — `document` body and
    // all, `project.settings`, `item_link`, `workspace_project` — so the mirror owes the same
    // answers here as for everything above; that is ANA-5 §12 criterion 19's second clause.
    documents_agree(&cache, &mem).await;
    upstream_agrees(&cache, &mem, &scope).await;
    projects_agree(&cache, &mem).await;

    teardown(db, &[&cache]).await;
}

/// ANA-5 §12 criterion 19's second clause, as a **suite** rather than as pairwise comparisons:
/// `store::conformance::READ_CASES` run over the mirror (plan D96).
///
/// `mirror_reads_equal_the_reference_store` above proves the mirror and `MemStore` agree on the
/// four new reads; `pg_conformance.rs::pg_store_read_conformance` proves Postgres and the suite
/// agree. This one closes the triangle, and with it criterion 7's second clause — the same diamond
/// read through `PgStore` and through `CacheStore` renders the same entries in the same canonical
/// order, which is what the prompt digest is a function of.
///
/// `CacheStore` is the only store in the workspace that implements `ReadStore` and not
/// `WriteStore`, so before `READ_CASES` existed there was no harness it could be a target of at
/// all.
#[tokio::test]
async fn the_mirror_passes_the_read_cases() {
    use htui_core::store::conformance;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    let refresh = settings(&db, 20);
    let projects = all_projects();

    // `run_all_reads` builds a store per case; the second pass onwards is an incremental no-op
    // against the same cursors, so this costs one full pull and five cheap ones rather than six
    // mirrors. The bindings are references so the futures the closure returns borrow the test's
    // scope and not the closure's own.
    let (pool, cache_ref, projects_ref, refresh_ref) = (&db.pool, &cache, &projects, &refresh);
    conformance::run_all_reads(move || async move {
        run_pass(pool, cache_ref, projects_ref, refresh_ref)
            .await
            .expect("one pass");
        cache_ref.clone()
    })
    .await;

    teardown(db, &[&cache]).await;
}

/// The spawned loop, which is what MOD-6 T4 actually wires up.
///
/// `run_pass` carries every other case here, so this one only pins the three things a free
/// function cannot: the first pass runs without waiting for a tick, a scope pushed through the
/// `watch` channel is picked up on the next pass, and `abort` stops the task.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_spawned_refresher_passes_and_follows_the_scope() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    // A scope of one project first, so the widening below is observable.
    let (scope_tx, scope_rx) = tokio::sync::watch::channel(vec![ids::PROJECT_HTUI]);
    let refresher = Refresher::spawn(
        db.pool.clone(),
        cache.clone(),
        scope_rx,
        RefreshSettings {
            // Long enough that only the immediate first pass and `trigger` can fire it.
            interval: std::time::Duration::from_secs(3_600),
            ..settings(&db, 20)
        },
    );

    let htui_items = wait_until(
        || async { mirror_count(cache.pool(), "item").await },
        |n| *n > 0,
    )
    .await
    .expect("the first pass runs immediately, without waiting for a tick");

    scope_tx
        .send(all_projects())
        .expect("the refresher still holds the receiver");
    refresher.trigger();
    let all_items = wait_until(
        || async { mirror_count(cache.pool(), "item").await },
        |n| *n > htui_items,
    )
    .await
    .expect("a widened scope is picked up on the next pass");
    assert!(all_items > htui_items);

    refresher.abort();
    assert!(
        wait_until(|| async { refresher.handle().is_finished() }, |done| *done)
            .await
            .is_some(),
        "abort stops the task",
    );

    teardown(db, &[&cache]).await;
}

/// Polls `probe` every 50 ms for five seconds, returning the first value that satisfies `done`.
///
/// The refresher is a task, so a test that reads after it has to wait for it; a fixed sleep would
/// be either flaky or slow.
async fn wait_until<T, F, Fut>(mut probe: F, done: impl Fn(&T) -> bool) -> Option<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = T>,
{
    for _ in 0..100 {
        let value = probe().await;
        if done(&value) {
            return Some(value);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    None
}

// ------------------------------------------------------------------------------------------------
// §11.4, mirror half
// ------------------------------------------------------------------------------------------------

#[tokio::test]
async fn five_thousand_events_replay_from_the_mirror_in_order() {
    let Some(db) = common::demo_db().await else {
        return;
    };

    // A fresh step of the finished run, so the last-N window certainly holds it.
    let step = StepId::new();
    sqlx::query(
        "INSERT INTO run_step (id, run_id, position, attempt, fanout_index, phase_name, status, \
         started_at, finished_at) VALUES ($1, $2, 9, 1, 0, 'replay', 'done', now(), now())",
    )
    .bind(step.as_uuid())
    .bind(ids::RUN_1.as_uuid())
    .execute(&db.pool)
    .await
    .expect("insert the replay step");

    let inserted: Vec<SessionEvent> = (0..5_000).map(|seq| synthetic_event(step, seq)).collect();
    let mut tx = db.pool.begin().await.expect("begin");
    for event in &inserted {
        sqlx::query(
            "INSERT INTO session_event (run_step_id, seq, turn, kind, role, tool_call_id, \
             payload, raw, at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(event.run_step_id.as_uuid())
        .bind(event.seq)
        .bind(event.turn)
        .bind(event.kind.as_str())
        .bind(event.role.as_str())
        .bind(event.tool_call_id.as_deref())
        .bind(&event.payload)
        .bind(event.raw.as_ref())
        .bind(event.at)
        .execute(&mut *tx)
        .await
        .expect("insert an event");
    }
    tx.commit().await.expect("commit");

    let cache = open_cache(&db).await;
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");

    let replayed = cache
        .step_events(step)
        .await
        .expect("replay")
        .expect("the step is cached");
    assert_eq!(replayed.len(), 5_000);
    assert_eq!(replayed, inserted, "same order, same content (11.4)");

    teardown(db, &[&cache]).await;
}

// ------------------------------------------------------------------------------------------------
// §11.6, the overlap window
// ------------------------------------------------------------------------------------------------

/// Criterion 6, both halves: the window catches the row, and without the window it is lost.
///
/// The shape matters. A held transaction alone is not enough to reproduce the gap - its
/// `updated_at` would still be ahead of a cursor that had not moved - so the sequence is the real
/// one of §4.4: the held write stamps `t0`, an *unheld* write on a second row stamps `t1 > t0` and
/// a pass carries the cursor to `t1`, and only then does the held transaction commit. The row is
/// now behind the cursor and exists nowhere in the mirror; `updated_at > t1 - overlap` is the one
/// thing that brings it back.
#[tokio::test]
async fn a_long_transaction_is_caught_by_the_overlap() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let wide = open_cache_named(&db, "wide-overlap").await;
    let narrow = open_cache_named(&db, "no-overlap").await;
    let base = settings(&db, 20);
    let wide_settings = RefreshSettings {
        overlap: std::time::Duration::from_secs(2),
        ..base
    };
    let narrow_settings = RefreshSettings {
        overlap: std::time::Duration::ZERO,
        ..base
    };

    for (cache, settings) in [(&wide, &wide_settings), (&narrow, &narrow_settings)] {
        run_pass(&db.pool, cache, &all_projects(), settings)
            .await
            .expect("the first pass");
    }
    let original = fixtures::demo_data()
        .items
        .iter()
        .find(|i| i.id == ids::HTUI_FEAT_1)
        .expect("the fixture item")
        .title
        .clone();
    assert_eq!(
        mirrored_title(&wide, ids::HTUI_FEAT_1).await,
        original,
        "the baseline pass mirrored the row as it was"
    );

    // A second connection updates the row at `t0` and holds the transaction open.
    let mut held = db.pool.acquire().await.expect("a second connection");
    sqlx::query("BEGIN")
        .execute(&mut *held)
        .await
        .expect("begin");
    sqlx::query("UPDATE item SET title = $1 WHERE id = $2")
        .bind("Edited inside a long transaction")
        .bind(ids::HTUI_FEAT_1.as_uuid())
        .execute(&mut *held)
        .await
        .expect("update inside the held transaction");

    // A committed write at `t1 > t0` on another row of the same table, so the pass below has
    // something to carry the cursor past `t0` with.
    sqlx::query("UPDATE item SET title = title WHERE id = $1")
        .bind(ids::HTUI_FEAT_2.as_uuid())
        .execute(&db.pool)
        .await
        .expect("a committed write after the held one");

    for (cache, settings) in [(&wide, &wide_settings), (&narrow, &narrow_settings)] {
        run_pass(&db.pool, cache, &all_projects(), settings)
            .await
            .expect("the pass that runs while the transaction is open");
    }

    sqlx::query("COMMIT")
        .execute(&mut *held)
        .await
        .expect("commit");
    drop(held);

    for (cache, settings) in [(&wide, &wide_settings), (&narrow, &narrow_settings)] {
        run_pass(&db.pool, cache, &all_projects(), settings)
            .await
            .expect("the pass after the commit");
    }

    assert_eq!(
        mirrored_title(&wide, ids::HTUI_FEAT_1).await,
        "Edited inside a long transaction",
        "the overlap window caught a write committed after the cursor moved past it (11.6)",
    );
    assert_eq!(
        mirrored_title(&narrow, ids::HTUI_FEAT_1).await,
        original,
        "and without the window the same write is lost, which is what the window is for",
    );

    teardown(db, &[&wide, &narrow]).await;
}

/// `item.title` as the mirror holds it.
async fn mirrored_title(cache: &CacheStore, item: htui_core::model::ItemId) -> String {
    cache
        .item(item)
        .await
        .expect("read the mirror")
        .expect("the item is mirrored")
        .title
}

#[tokio::test]
async fn steps_beyond_n_lose_their_events() {
    let Some(db) = common::demo_db().await else {
        return;
    };

    // The fixture only gives `STEP_PLAN` events; the newest finished step needs some too, or
    // "the newest keeps its events" has nothing to assert on.
    //
    // `refresh_transcripts` orders by `finished_at DESC` **within one project**, and MOD-4's
    // fixture growth (blueprint F-P) put `RUN_3` on `HTUI_ANA_1`, which is `PROJECT_HTUI` too:
    // its two candidates finish at hours 15 and 16 of day 1, after `STEP_REVIEW`'s 12. So the
    // project's newest finished step is now the fan-out loser, and naming `STEP_REVIEW` here
    // would assert that a step outside the window keeps its events.
    let newest = ids::STEP_R3_RESEARCH_B;
    for seq in 0..3 {
        let event = synthetic_event(newest, seq);
        sqlx::query(
            "INSERT INTO session_event (run_step_id, seq, turn, kind, role, payload, at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(event.run_step_id.as_uuid())
        .bind(event.seq)
        .bind(event.turn)
        .bind(event.kind.as_str())
        .bind(event.role.as_str())
        .bind(&event.payload)
        .bind(event.at)
        .execute(&db.pool)
        .await
        .expect("insert an event on the newest step");
    }

    let cache = open_cache(&db).await;

    // With room for both, both are cached.
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("the wide pass");
    assert!(
        cache
            .step_events(ids::STEP_PLAN)
            .await
            .expect("read")
            .is_some()
    );
    assert!(cache.step_events(newest).await.expect("read").is_some());

    // With room for one, only the newest finished step keeps its events.
    let report = run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 1))
        .await
        .expect("the narrow pass");
    assert!(report.trimmed > 0, "the older step was trimmed");
    assert!(
        cache.step_events(newest).await.expect("read").is_some(),
        "the newest finished step keeps its events",
    );
    assert_eq!(
        cache.step_events(ids::STEP_PLAN).await.expect("read"),
        None,
        "a step outside the last N is `None`, not an empty Vec (6.1)",
    );

    teardown(db, &[&cache]).await;
}

/// §6.2 step 4 selects the last N **finished** steps.
///
/// The presence probe of `refresh_transcripts` is existence-only ("this step already has rows, so
/// skip it"), which is sound for a finished step - `session_event` is append-only - and wrong for a
/// running one: its first partial copy would be frozen for the rest of the session. A running step
/// is therefore not a candidate at all until it has a `finished_at`.
#[tokio::test]
async fn a_running_step_is_mirrored_only_once_it_has_finished() {
    let Some(db) = common::demo_db().await else {
        return;
    };

    // A step of the fixture's finished run that is still going: no `finished_at`, three events.
    let running = StepId::new();
    sqlx::query(
        "INSERT INTO run_step (id, run_id, position, attempt, fanout_index, phase_name, status, \
                               started_at, finished_at) \
         VALUES ($1, $2, 99, 1, 0, 'implement', 'running', now(), NULL)",
    )
    .bind(running.as_uuid())
    .bind(ids::RUN_1.as_uuid())
    .execute(&db.pool)
    .await
    .expect("insert a running step");
    for seq in 0..3 {
        let event = synthetic_event(running, seq);
        sqlx::query(
            "INSERT INTO session_event (run_step_id, seq, turn, kind, role, payload, at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(event.run_step_id.as_uuid())
        .bind(event.seq)
        .bind(event.turn)
        .bind(event.kind.as_str())
        .bind(event.role.as_str())
        .bind(&event.payload)
        .bind(event.at)
        .execute(&db.pool)
        .await
        .expect("insert an event on the running step");
    }

    let cache = open_cache(&db).await;
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("the pass that sees the step running");
    assert_eq!(
        cache.step_events(running).await.expect("read"),
        None,
        "a running step is not one of the last N finished steps (6.2)",
    );

    // Two more events land and the step finishes; now the whole log is copied at once.
    for seq in 3..5 {
        let event = synthetic_event(running, seq);
        sqlx::query(
            "INSERT INTO session_event (run_step_id, seq, turn, kind, role, payload, at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(event.run_step_id.as_uuid())
        .bind(event.seq)
        .bind(event.turn)
        .bind(event.kind.as_str())
        .bind(event.role.as_str())
        .bind(&event.payload)
        .bind(event.at)
        .execute(&db.pool)
        .await
        .expect("insert a later event");
    }
    sqlx::query("UPDATE run_step SET status = 'done', finished_at = now() WHERE id = $1")
        .bind(running.as_uuid())
        .execute(&db.pool)
        .await
        .expect("finish the step");

    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("the pass that sees it finished");
    let mirrored = cache
        .step_events(running)
        .await
        .expect("read")
        .expect("a finished step is mirrored");
    assert_eq!(
        mirrored.iter().map(|e| e.seq).collect::<Vec<i32>>(),
        vec![0, 1, 2, 3, 4],
        "every event of the finished step is there, not the three of the first pass",
    );

    teardown(db, &[&cache]).await;
}
