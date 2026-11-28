//! The `links` topic of `cache`.

use super::*;

#[tokio::test]
async fn a_tombstoned_link_disappears_from_the_mirror() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    let settings = settings(&db, 20);

    run_pass(&db.pool, &cache, &all_projects(), &settings)
        .await
        .expect("the first pass");
    assert!(
        cache
            .links(ids::HTUI_FEAT_2, 1)
            .await
            .expect("links")
            .edges
            .iter()
            .any(|e| e.from_item_id == ids::HTUI_FEAT_2 && e.to_item_id == ids::HTUI_FEAT_1),
        "the live edge is mirrored first",
    );

    sqlx::query(
        "UPDATE item_link SET deleted_at = now() WHERE from_item_id = $1 AND to_item_id = $2",
    )
    .bind(ids::HTUI_FEAT_2.as_uuid())
    .bind(ids::HTUI_FEAT_1.as_uuid())
    .execute(&db.pool)
    .await
    .expect("tombstone the edge");

    let report = run_pass(&db.pool, &cache, &all_projects(), &settings)
        .await
        .expect("the pass that sees the tombstone");
    assert!(report.tombstones >= 1);

    let graph = cache.links(ids::HTUI_FEAT_2, 1).await.expect("links");
    assert!(
        !graph
            .edges
            .iter()
            .any(|e| e.from_item_id == ids::HTUI_FEAT_2 && e.to_item_id == ids::HTUI_FEAT_1),
        "the tombstoned edge is gone from the mirror",
    );
    let remaining: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM item_link WHERE from_item_id = ? AND to_item_id = ?",
    )
    .bind(ids::HTUI_FEAT_2.to_string())
    .bind(ids::HTUI_FEAT_1.to_string())
    .fetch_one(cache.pool())
    .await
    .expect("count the mirrored row");
    assert_eq!(remaining, 0, "the row itself is deleted, not flagged");

    teardown(db, &[&cache]).await;
}

/// MOD-150 M3 T2 (plan D9): a proposed document link reaches the mirror on the next pass, and the
/// offline `links` answers its `documents` as Postgres does, pinned version and latest included; a
/// withdrawal is a tombstone on Postgres and a deletion here, as `item_link`'s is.
///
/// Both links are written through `PgStore` by `RUN_1`'s implement step (unleased in the fixture,
/// so `StepFence::Unleased` passes): `FEAT-1` implements `ANA-1` research v1 (latest v3) and
/// relates to `ANA-1`'s verdict at its latest.
#[tokio::test]
async fn a_document_link_is_mirrored_and_a_withdrawal_deletes_it() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    let settings = settings(&db, 20);

    run_pass(&db.pool, &cache, &all_projects(), &settings)
        .await
        .expect("the first pass");
    assert_eq!(
        mirror_count(cache.pool(), "item_artifact_link").await,
        0,
        "the fixture holds no document link (plan D10)"
    );

    let research = DocumentRef {
        owner: "ANA-1".to_owned(),
        kind: "research".to_owned(),
        version: Some(1),
    };
    let pinned = db
        .store
        .propose_document_link(
            StepFence::Unleased,
            ProposeDocumentLink {
                from: ids::HTUI_FEAT_1,
                kind: ArtifactLinkKind::Implements,
                to: research.clone(),
                step: ids::STEP_IMPL,
            },
        )
        .await
        .expect("FEAT-1 implements ANA-1 research v1");
    let verdict = db
        .store
        .propose_document_link(
            StepFence::Unleased,
            ProposeDocumentLink {
                from: ids::HTUI_FEAT_1,
                kind: ArtifactLinkKind::Relates,
                to: DocumentRef {
                    owner: "ANA-1".to_owned(),
                    kind: "verdict".to_owned(),
                    version: None,
                },
                step: ids::STEP_IMPL,
            },
        )
        .await
        .expect("FEAT-1 relates to ANA-1's verdict");
    assert_eq!(
        (pinned.document.version, pinned.document.latest_version),
        (1, 3),
        "an older version is pinned as named"
    );

    let report = run_pass(&db.pool, &cache, &all_projects(), &settings)
        .await
        .expect("the pass that sees the links");
    assert_eq!(report.rows("item_artifact_link"), 2, "both links upserted");
    assert_eq!(mirror_count(cache.pool(), "item_artifact_link").await, 2);

    for (root, hops) in [
        (ids::HTUI_FEAT_1, 0),
        (ids::HTUI_FEAT_1, 2),
        (ids::HTUI_FEAT_2, 1),
    ] {
        let online = db.store.links(root, hops).await.expect("pg links");
        assert_eq!(
            canonical(cache.links(root, hops).await.expect("cache links")),
            canonical(online.clone()),
            "links({root}, {hops}), documents included"
        );
        assert_eq!(
            online
                .documents
                .iter()
                .filter(|d| d.from_item_id == ids::HTUI_FEAT_1)
                .count(),
            2,
            "both of FEAT-1's documents are in the graph of {root}"
        );
    }
    let offline = cache.links(ids::HTUI_FEAT_1, 0).await.expect("cache links");
    assert_eq!(
        offline.documents,
        vec![pinned.document.clone(), verdict.document.clone()],
        "the mirror answers what the writes answered, in sort_documents' order (kind first)"
    );

    db.store
        .withdraw_document_link(
            StepFence::Unleased,
            WithdrawDocumentLink {
                from: ids::HTUI_FEAT_1,
                kind: ArtifactLinkKind::Implements,
                to: research,
                step: ids::STEP_IMPL,
            },
        )
        .await
        .expect("withdraw the research link");
    let report = run_pass(&db.pool, &cache, &all_projects(), &settings)
        .await
        .expect("the pass that sees the tombstone");
    assert!(report.tombstones >= 1, "the withdrawal is a tombstone");

    let offline = cache.links(ids::HTUI_FEAT_1, 0).await.expect("cache links");
    assert_eq!(
        offline.documents,
        vec![verdict.document.clone()],
        "the withdrawn link is gone from the mirror's graph"
    );
    assert_eq!(
        offline,
        db.store.links(ids::HTUI_FEAT_1, 0).await.expect("pg links"),
        "and the two backends agree after it"
    );
    let ids_left: Vec<String> = sqlx::query_scalar("SELECT id FROM item_artifact_link")
        .fetch_all(cache.pool())
        .await
        .expect("list the mirrored rows");
    assert_eq!(
        ids_left,
        vec![verdict.link.id.to_string()],
        "the row itself is deleted, not flagged"
    );

    teardown(db, &[&cache]).await;
}

/// MOD-133 M1 (plan D5, D7): `integration` is mirrored, and the mirror's readiness reads it. The
/// fixture's `agy:FIX-1 --blocked_by--> agy:ANA-1` is released by `RUN_7` (`done`); a refused
/// record of that run holds FIX-1 out of `items(ready)` offline exactly as on Postgres, and the
/// next pass after it lands releases FIX-1 again. A `pending` record holds it too: only
/// `landed | pr_merged` counts as landed.
#[tokio::test]
async fn a_refused_integration_holds_its_dependent_offline() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: all_projects(),
    };
    let ready = ItemFilter {
        ready: Some(true),
        ..ItemFilter::default()
    };
    let fix_1_ready =
        |rows: &[htui_core::model::ItemSummary]| rows.iter().any(|row| row.id == ids::AGY_FIX_1);

    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("first pass");
    let before = cache.items(&scope, &ready).await.expect("cache items");
    assert!(
        fix_1_ready(&before),
        "no record: FIX-1 is ready, today's rule"
    );

    // The fixture has no `repo` row (blueprint F-P); the record keys on one.
    let repo: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO repo (project_id, name, is_primary) VALUES ($1, 'agy', true) RETURNING id",
    )
    .bind(ids::PROJECT_AGY.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("a repo for the record to key on");
    sqlx::query(
        "INSERT INTO integration (run_id, repo_id, project_id, mode, remote, target_branch, \
                                  state, refusal) \
         VALUES ($1, $2, $3, 'push', 'https://forge.invalid/agy.git', 'main', 'refused', \
                 'non_fast_forward: main on the remote has moved; merge it locally, then retry')",
    )
    .bind(ids::RUN_7.as_uuid())
    .bind(repo)
    .bind(ids::PROJECT_AGY.as_uuid())
    .execute(&db.pool)
    .await
    .expect("a refused record of agy:ANA-1's done run");

    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("second pass");
    assert_eq!(mirror_count(cache.pool(), "integration").await, 1);
    let row = sqlx::query(
        "SELECT run_id, repo_id, project_id, mode, remote, target_branch, state, refusal, \
                landed_hash FROM integration",
    )
    .fetch_one(cache.pool())
    .await
    .expect("the mirrored record");
    let text = |column: &str| row.try_get::<Option<String>, _>(column).expect(column);
    assert_eq!(text("run_id"), Some(ids::RUN_7.to_string()));
    assert_eq!(text("repo_id"), Some(repo.to_string()));
    assert_eq!(text("project_id"), Some(ids::PROJECT_AGY.to_string()));
    assert_eq!(text("mode").as_deref(), Some("push"));
    assert_eq!(text("target_branch").as_deref(), Some("main"));
    assert_eq!(text("state").as_deref(), Some("refused"));
    assert!(text("refusal").is_some_and(|r| r.starts_with("non_fast_forward: ")));
    assert_eq!(text("landed_hash"), None);

    let held = cache.items(&scope, &ready).await.expect("cache items");
    assert!(!fix_1_ready(&held), "a refused record holds FIX-1 offline");
    assert_eq!(
        held,
        db.store.items(&scope, &ready).await.expect("pg items")
    );
    let not_ready = ItemFilter {
        ready: Some(false),
        ..ItemFilter::default()
    };
    assert_eq!(
        cache.items(&scope, &not_ready).await.expect("cache items"),
        db.store.items(&scope, &not_ready).await.expect("pg items"),
    );

    sqlx::query("UPDATE integration SET state = 'pending', refusal = NULL WHERE run_id = $1")
        .bind(ids::RUN_7.as_uuid())
        .execute(&db.pool)
        .await
        .expect("back to pending");
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("third pass");
    let pending = cache.items(&scope, &ready).await.expect("cache items");
    assert!(!fix_1_ready(&pending), "a pending record holds FIX-1 too");
    assert_eq!(
        pending,
        db.store.items(&scope, &ready).await.expect("pg items")
    );

    sqlx::query(
        "UPDATE integration SET state = 'landed', landed_hash = 'd4e5f6a7' WHERE run_id = $1",
    )
    .bind(ids::RUN_7.as_uuid())
    .execute(&db.pool)
    .await
    .expect("landed");
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("fourth pass");
    let landed = cache.items(&scope, &ready).await.expect("cache items");
    assert!(fix_1_ready(&landed), "a landed record releases FIX-1");
    assert_eq!(
        landed,
        db.store.items(&scope, &ready).await.expect("pg items")
    );
    let state: String = sqlx::query_scalar("SELECT state FROM integration")
        .fetch_one(cache.pool())
        .await
        .expect("the mirrored state");
    assert_eq!(state, "landed");

    teardown(db, &[&cache]).await;
}
