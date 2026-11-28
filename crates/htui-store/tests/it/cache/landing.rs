//! The `landing` topic of `cache`.

use super::*;

/// MOD-133 M2 T3 (E3, E4): the mirror derives `landing` and `landing refused` from the records of
/// the latest graph run exactly as Postgres does, and lists a refused record's waiting candidate
/// equal to Postgres'. `htui:ANA-1` (`RUN_3`, `done`) gets a `pending` record and reads `landing`;
/// `agy:ANA-1` (`RUN_7`, `done`) gets two `refused` records and reads `landing refused`, and is a
/// waiting candidate holding both; `htui:FEAT-1`'s older `done` run (`RUN_1`) gets a `refused`
/// record too, which must not move it off `running` (its latest run is `RUN_4`): the same run's
/// records only. The demo holds no repo (plan D110), so the case seeds them on Postgres.
#[tokio::test]
async fn the_mirror_derives_the_landing_like_postgres() {
    use htui_core::model::{IntegrateMode, RunLanding};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let store = &db.store;
    let repo = |project: ProjectId, name: &'static str| {
        let pool = db.pool.clone();
        async move {
            sqlx::query_scalar::<_, uuid::Uuid>(
                "INSERT INTO repo (project_id, name, is_primary) \
                 VALUES ($1, $2, NOT EXISTS (SELECT 1 FROM repo WHERE project_id = $1 AND is_primary)) \
                 RETURNING id",
            )
            .bind(project.as_uuid())
            .bind(name)
            .fetch_one(&pool)
            .await
            .expect("a repo for the records to key on")
        }
    };
    let (htui, agy_web, agy_api) = (
        repo(ids::PROJECT_HTUI, "htui").await,
        repo(ids::PROJECT_AGY, "web").await,
        repo(ids::PROJECT_AGY, "api").await,
    );
    let record =
        |run: RunId, repo: uuid::Uuid, project: ProjectId, refusal: Option<&'static str>| {
            let pool = db.pool.clone();
            async move {
                sqlx::query(
                    "INSERT INTO integration (run_id, repo_id, project_id, mode, remote, \
                                          target_branch, state, refusal) \
                 VALUES ($1, $2, $3, 'push', 'https://forge.invalid/x.git', 'main', \
                         CASE WHEN $4::text IS NULL THEN 'pending' ELSE 'refused' END, $4)",
                )
                .bind(run.as_uuid())
                .bind(repo)
                .bind(project.as_uuid())
                .bind(refusal)
                .execute(&pool)
                .await
                .expect("an integration record");
            }
        };
    record(ids::RUN_3, htui, ids::PROJECT_HTUI, None).await;
    record(
        ids::RUN_7,
        agy_web,
        ids::PROJECT_AGY,
        Some("non_fast_forward: main on the remote has moved; merge it locally, then retry"),
    )
    .await;
    record(
        ids::RUN_7,
        agy_api,
        ids::PROJECT_AGY,
        Some("rejected: the remote refused the push"),
    )
    .await;
    record(
        ids::RUN_1,
        htui,
        ids::PROJECT_HTUI,
        Some("rejected: an older run's refusal"),
    )
    .await;

    let cache = open_cache(&db).await;
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");
    assert_eq!(mirror_count(cache.pool(), "integration").await, 4);
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: all_projects(),
    };

    let mut filters = vec![
        ItemFilter::default(),
        ItemFilter {
            states: Some(vec![ItemState::Landing, ItemState::LandRefused]),
            ..ItemFilter::default()
        },
    ];
    filters.extend(ItemState::ALL.iter().map(|state| ItemFilter {
        states: Some(vec![*state]),
        ..ItemFilter::default()
    }));
    for filter in &filters {
        let mirrored = cache.items(&scope, filter).await.expect("cache items");
        assert_eq!(
            mirrored,
            store.items(&scope, filter).await.expect("pg items"),
            "items for {filter:?}"
        );
        if let Some([state]) = filter.states.as_deref() {
            assert!(
                mirrored.iter().all(|row| row.state() == *state),
                "every row of {filter:?} reads `{}`",
                state.word()
            );
        }
    }
    let listed = cache
        .items(&scope, &ItemFilter::default())
        .await
        .expect("cache items");
    let row = |id| {
        listed
            .iter()
            .find(|row| row.id == id)
            .map(|row| (row.latest_run_landing, row.state()))
            .expect("listed")
    };
    assert_eq!(
        row(ids::HTUI_ANA_1),
        (Some(RunLanding::Pending), ItemState::Landing)
    );
    assert_eq!(
        row(ids::AGY_ANA_1),
        (Some(RunLanding::Refused), ItemState::LandRefused)
    );
    assert_eq!(
        row(ids::HTUI_FEAT_1),
        (None, ItemState::Running),
        "an older run's refusal is not the latest run's"
    );

    for item in [ids::AGY_FIX_1, ids::HTUI_ANA_1, ids::HTUI_FEAT_1] {
        let mirrored = canonical(cache.links(item, 2).await.expect("cache links"));
        assert_eq!(
            mirrored,
            canonical(store.links(item, 2).await.expect("pg links")),
            "links of {item}"
        );
        for node in &mirrored.nodes {
            if node.item_id == ids::AGY_ANA_1 {
                assert_eq!(node.state(), ItemState::LandRefused, "links of {item}");
            }
        }
    }
    for bound in [
        PromptScope::project_only(ids::PROJECT_AGY),
        PromptScope::project_only(ids::PROJECT_HTUI),
    ] {
        let mirrored = cache
            .upstream_summaries(ids::AGY_FIX_1, 2, &bound)
            .await
            .expect("cache upstream_summaries");
        assert_eq!(
            mirrored,
            store
                .upstream_summaries(ids::AGY_FIX_1, 2, &bound)
                .await
                .expect("pg upstream_summaries"),
            "upstream_summaries(agy:FIX-1, 2, {bound:?})"
        );
        let states: Vec<_> = mirrored
            .iter()
            .map(|entry| (entry.item_id, entry.state()))
            .collect();
        assert!(states.contains(&(ids::AGY_ANA_1, ItemState::LandRefused)));
        assert!(states.contains(&(ids::HTUI_ANA_1, ItemState::Landing)));
    }
    let coverage = cache
        .requirement_coverage(ids::REQ_ENT_1)
        .await
        .expect("cache requirement_coverage");
    assert_eq!(
        coverage,
        store
            .requirement_coverage(ids::REQ_ENT_1)
            .await
            .expect("pg requirement_coverage"),
        "coverage rows, the landing included"
    );
    assert!(
        coverage
            .iter()
            .any(|row| row.item.id == ids::HTUI_ANA_1 && row.item.state() == ItemState::Landing)
    );

    let mirrored = cache
        .waiting_candidates(&scope)
        .await
        .expect("cache waiting_candidates");
    assert_eq!(
        mirrored,
        store
            .waiting_candidates(&scope)
            .await
            .expect("pg waiting_candidates")
    );
    let candidate = mirrored
        .iter()
        .find(|candidate| candidate.item.id == ids::AGY_ANA_1)
        .expect("agy:ANA-1's refused landing waits");
    assert!(
        candidate.runs.is_empty(),
        "the done run is not an active run"
    );
    let refused: Vec<_> = candidate
        .refused
        .iter()
        .map(|r| {
            (
                r.run,
                r.repo.as_uuid(),
                r.repo_name.as_str(),
                r.mode,
                r.target_branch.as_str(),
            )
        })
        .collect();
    assert_eq!(
        refused,
        [
            (ids::RUN_7, agy_api, "api", IntegrateMode::Push, "main"),
            (ids::RUN_7, agy_web, "web", IntegrateMode::Push, "main"),
        ],
        "that run's refused records, by repo name"
    );
    assert!(
        candidate.refused[1]
            .refusal
            .starts_with("non_fast_forward: ")
    );
    assert!(
        mirrored
            .iter()
            .all(|candidate| candidate.item.id == ids::AGY_ANA_1 || candidate.refused.is_empty()),
        "only the refused landing's candidate holds records"
    );
    assert!(
        !mirrored
            .iter()
            .any(|candidate| [ids::HTUI_ANA_1, ids::HTUI_FEAT_1].contains(&candidate.item.id)),
        "a pending landing and an older run's refusal are not waiting"
    );

    teardown(db, &[&cache]).await;
}

/// MOD-135 M1 (S1, S2, S5): the mirror derives the `close-out` waiting row and the close-out
/// checklist exactly as Postgres does. `htui:ANA-1` (`RUN_3`, `done`) gets a `landed` record, a
/// suspect citation and an open `parent` child (`htui:FEAT-1`), so it waits for its close-out;
/// `agy:ANA-1` (`RUN_7`, `done`) gets a `pending` record, so it does not; `htui:FEAT-1` is still
/// running. One pass, then the waiting list and the three checklists are compared, Postgres
/// against the mirror.
#[tokio::test]
async fn the_mirror_derives_close_out_rows_and_checklists_like_postgres() {
    use htui_core::model::{NewRequirement, Priority, RequirementPatch, RequirementUpdate};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let store = &db.store;
    let repo = |project: ProjectId, name: &'static str| {
        let pool = db.pool.clone();
        async move {
            sqlx::query_scalar::<_, uuid::Uuid>(
                "INSERT INTO repo (project_id, name, is_primary) \
                 VALUES ($1, $2, NOT EXISTS (SELECT 1 FROM repo WHERE project_id = $1 AND is_primary)) \
                 RETURNING id",
            )
            .bind(project.as_uuid())
            .bind(name)
            .fetch_one(&pool)
            .await
            .expect("a repo for the records to key on")
        }
    };
    let (htui, agy) = (
        repo(ids::PROJECT_HTUI, "htui").await,
        repo(ids::PROJECT_AGY, "agy").await,
    );
    let record = |run: RunId, repo: uuid::Uuid, project: ProjectId, landed: bool| {
        let pool = db.pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO integration (run_id, repo_id, project_id, mode, remote, \
                                          target_branch, state, landed_hash) \
                 VALUES ($1, $2, $3, 'push', 'https://forge.invalid/x.git', 'main', \
                         CASE WHEN $4 THEN 'landed' ELSE 'pending' END, \
                         CASE WHEN $4 THEN 'd4e5f6a7' END)",
            )
            .bind(run.as_uuid())
            .bind(repo)
            .bind(project.as_uuid())
            .bind(landed)
            .execute(&pool)
            .await
            .expect("an integration record");
        }
    };
    record(ids::RUN_3, htui, ids::PROJECT_HTUI, true).await;
    record(ids::RUN_7, agy, ids::PROJECT_AGY, false).await;

    sqlx::query("INSERT INTO item_link (from_item_id, to_item_id, kind) VALUES ($1, $2, 'parent')")
        .bind(ids::HTUI_FEAT_1.as_uuid())
        .bind(ids::HTUI_ANA_1.as_uuid())
        .execute(&db.pool)
        .await
        .expect("htui:FEAT-1 is a child of htui:ANA-1");

    let cited = store
        .mint_requirement(
            ids::AREA_ENT,
            NewRequirement {
                id: htui_core::model::RequirementId::new(),
                body: "Close-out reads its suspect citations.".to_owned(),
                rationale: String::new(),
                priority: Priority::Must,
                created_by: ids::USER,
                box_id: None,
                refines_id: None,
            },
        )
        .await
        .expect("mint a requirement");
    store
        .cite(ids::HTUI_ANA_1, cited.id, CitationKind::Addresses, None)
        .await
        .expect("cite it from htui:ANA-1");
    let amended = store
        .amend_requirement(
            cited.id,
            cited.version,
            RequirementPatch {
                body: Some("Close-out reads every suspect citation.".to_owned()),
                rationale: None,
                priority: None,
                author_id: ids::USER,
                box_id: None,
                reason: "amended".to_owned(),
            },
            ids::HTUI_FIX_1,
        )
        .await
        .expect("amend it");
    assert!(
        matches!(amended, RequirementUpdate::Updated(_)),
        "the amend moves the requirement on, so the citation is suspect"
    );

    let cache = open_cache(&db).await;
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");
    assert_eq!(mirror_count(cache.pool(), "integration").await, 2);
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: all_projects(),
    };

    let mirrored = cache
        .waiting_candidates(&scope)
        .await
        .expect("cache waiting_candidates");
    assert_eq!(
        mirrored,
        store
            .waiting_candidates(&scope)
            .await
            .expect("pg waiting_candidates"),
        "the waiting candidates, `close_out` included"
    );
    let close_out = |item| {
        mirrored
            .iter()
            .find(|candidate| candidate.item.id == item)
            .and_then(|candidate| candidate.close_out)
    };
    let waiting = close_out(ids::HTUI_ANA_1).expect("htui:ANA-1 waits for its close-out");
    assert_eq!(waiting.run, ids::RUN_3);
    let run_3 = store
        .run(ids::RUN_3)
        .await
        .expect("read RUN_3")
        .expect("RUN_3 exists");
    let record_at: chrono::DateTime<Utc> =
        sqlx::query_scalar("SELECT updated_at FROM integration WHERE run_id = $1")
            .bind(ids::RUN_3.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("RUN_3's record");
    assert_eq!(
        (waiting.run_queued_at, waiting.since),
        (run_3.queued_at, run_3.updated_at.max(record_at)),
        "since: the later of the run's and its records' `updated_at`"
    );
    assert_eq!(
        close_out(ids::AGY_ANA_1),
        None,
        "a pending record is not settled"
    );

    for item in [ids::HTUI_ANA_1, ids::AGY_ANA_1, ids::HTUI_FEAT_1] {
        assert_eq!(
            cache
                .close_out_checklist(item)
                .await
                .expect("cache close_out_checklist"),
            store
                .close_out_checklist(item)
                .await
                .expect("pg close_out_checklist"),
            "the checklist of {item}"
        );
    }
    let list = cache
        .close_out_checklist(ids::HTUI_ANA_1)
        .await
        .expect("cache close_out_checklist");
    assert!(list.waiting && list.landed && list.finished);
    assert!(
        list.suspect
            .iter()
            .any(|row| row.requirement.id == cited.id),
        "the amended citation is suspect, got {:?}",
        list.suspect
    );
    assert_eq!(
        list.open_children
            .iter()
            .map(|child| child.item)
            .collect::<Vec<_>>(),
        [ids::HTUI_FEAT_1],
        "the open child"
    );
    assert_eq!(
        list.records
            .iter()
            .map(|row| (row.repo_name.as_str(), row.record.state))
            .collect::<Vec<_>>(),
        [("htui", htui_core::model::IntegrationState::Landed)]
    );
    let pending = cache
        .close_out_checklist(ids::AGY_ANA_1)
        .await
        .expect("cache close_out_checklist");
    assert!(!pending.landed && !pending.waiting && pending.finished);
    assert_eq!(
        pending.proposed,
        Resolution::Withdrawn,
        "an unlanded finished item proposes `withdrawn`"
    );
    assert!(
        !pending.closable.contains(&Resolution::Done),
        "and cannot close as `done`"
    );
    let running = cache
        .close_out_checklist(ids::HTUI_FEAT_1)
        .await
        .expect("cache close_out_checklist");
    assert!(
        running.live_run.is_some() && running.closable.is_empty(),
        "a live run closes nothing"
    );
    let unknown = cache
        .close_out_checklist(htui_core::model::ItemId::new())
        .await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "item", .. })),
        "an unknown item is NotFound, got {unknown:?}"
    );

    teardown(db, &[&cache]).await;
}

/// MOD-38 T5 (blueprint §6.3): `item.resolution` reaches the mirror, and so do the four
/// requirement tables' names.
///
/// `FIX-1` is the fixture's closed item, backfilled to `done`; `agy` `FIX-1` is closed on Postgres
/// between two passes as `withdrawn`, which is the value only `close_out` can write and the
/// status-derived default would never produce.
#[tokio::test]
async fn a_closed_item_mirrors_its_resolution() {
    assert_eq!(
        htui_store::cache::MIRRORED_TABLES.len(),
        25,
        "MOD-38 adds requirement_spec, requirement_area, requirement and item_requirement; \
         MOD-139 adds run_plan; MOD-150 M3 adds item_artifact_link; MOD-133 adds integration; MOD-130 M1 adds target",
    );
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    let settings = settings(&db, 20);

    run_pass(&db.pool, &cache, &all_projects(), &settings)
        .await
        .expect("the first pass");
    let fix = cache
        .item(ids::HTUI_FIX_1)
        .await
        .expect("read the mirror")
        .expect("FIX-1 is mirrored");
    assert_eq!(fix.status, Status::Closed);
    assert_eq!(
        fix.resolution,
        Some(Resolution::Done),
        "the fixture's closed item"
    );
    let open = cache
        .item(ids::AGY_FIX_1)
        .await
        .expect("read the mirror")
        .expect("agy FIX-1 is mirrored");
    assert_eq!(open.resolution, None, "an open item has no resolution");

    db.store
        .close_out(
            ids::AGY_FIX_1,
            Resolution::Withdrawn,
            None,
            NewDocument {
                id: DocumentId::new(),
                item_id: ids::AGY_FIX_1,
                kind: "summary".to_owned(),
                title: "Withdrawn".to_owned(),
                body: String::new(),
                produced_by_step_id: None,
                created_by: ids::USER,
                created_at: Utc::now(),
            },
            &[],
        )
        .await
        .expect("close agy FIX-1 out as withdrawn");
    run_pass(&db.pool, &cache, &all_projects(), &settings)
        .await
        .expect("the pass that sees the close-out");

    let closed = cache
        .item(ids::AGY_FIX_1)
        .await
        .expect("read the mirror")
        .expect("agy FIX-1 is still mirrored");
    assert_eq!(closed.status, Status::Closed);
    assert_eq!(closed.resolution, Some(Resolution::Withdrawn));
    let raw: Option<String> = sqlx::query_scalar("SELECT resolution FROM item WHERE id = ?")
        .bind(ids::AGY_FIX_1.to_string())
        .fetch_one(cache.pool())
        .await
        .expect("read the mirrored column");
    assert_eq!(
        raw.as_deref(),
        Some("withdrawn"),
        "stored as its Postgres text"
    );

    teardown(db, &[&cache]).await;
}
