//! The `personas` topic of `pg_criteria`.

use super::*;

/// Review L2: a mint that lands while `delete_item_kind` is deciding must still get D6's sentence.
///
/// The two statements the delete used to be - `count(*)` the holders, then `DELETE` - are two
/// autocommit round trips, so an item minted between them is invisible to the count and present by
/// the time the `item.kind_id` foreign key is checked. PRD D6 asks the refusal to "name what holds
/// it" and what came back instead was the constraint name and Postgres's own wording.
///
/// Deterministic by the same device `a_child_committed_mid_delete_is_never_missing_from_the_count`
/// uses: the racing insert takes a `FOR KEY SHARE` lock on the `item_kind` row, so the delete
/// parks on it until the commit.
#[tokio::test(flavor = "multi_thread")]
async fn a_mint_racing_a_kind_delete_still_names_what_holds_it() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let kind = race_kind(&db.pool).await;

    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::query(
        "INSERT INTO item (project_id, kind_id, key_prefix, key_number, title, created_by) \
         VALUES ($1, $2, $3, 1, 'raced in', $4)",
    )
    .bind(ids::PROJECT_HTUI.as_uuid())
    .bind(kind.as_uuid())
    .bind(RACE_PREFIX)
    .bind(ids::USER.as_uuid())
    .execute(&mut racer)
    .await
    .expect("the racing mint");

    let store = db.store.clone();
    let deleting = tokio::spawn(async move { store.delete_item_kind(kind).await });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");

    match deleting.await.expect("the delete task") {
        Err(htui_core::store::StoreError::Constraint(text)) => assert!(
            text.contains("is held by 1 items"),
            "the refusal names what holds it (PRD D6), got `{text}`"
        ),
        other => panic!("a kind an item holds is Constraint, got {other:?}"),
    }
    let still_there: i64 = sqlx::query_scalar("SELECT count(*) FROM item_kind WHERE id = $1")
        .bind(kind.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("count the kind");
    assert_eq!(
        still_there, 1,
        "the refused delete removed nothing, so the item that holds it still has its kind"
    );

    db.drop_db().await;
}

/// MOD-26 milestone 2 D14 (I-9): a bind that commits while `delete_persona` waits on it is seen
/// by the guarded `DELETE`, so the deleter reads the "bound to" sentence, never a raw `23503`.
///
/// The racing `UPDATE` takes `FOR KEY SHARE` on the persona row through
/// `fk_step_graph_phase_persona`; the delete's `SELECT ... FOR UPDATE` parks on it until the
/// commit, the `a_mint_racing_a_kind_delete_still_names_what_holds_it` device.
#[tokio::test(flavor = "multi_thread")]
async fn a_bind_racing_a_persona_delete_still_names_the_phase() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let reviewer = ids::PERSONA_REVIEWER;
    let review = htui_feature_phase(&db.store, "review").await;

    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::query("UPDATE step_graph_phase SET persona_id = $1 WHERE id = $2")
        .bind(reviewer.as_uuid())
        .bind(review.id.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racing bind");

    let store = db.store.clone();
    let deleting = tokio::spawn(async move { store.delete_persona(reviewer).await });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");

    match deleting.await.expect("the delete task") {
        Err(htui_core::store::StoreError::Constraint(text)) => assert_eq!(
            text,
            "persona `reviewer` is bound to 1 phase (`htui/feature/review`); clear it in \
             Settings \u{203a} Kinds first",
            "the refusal names the phase the racing bind wrote (I-9)"
        ),
        other => panic!("a persona a phase binds is Constraint, got {other:?}"),
    }
    let still_there: i64 = sqlx::query_scalar("SELECT count(*) FROM persona WHERE id = $1")
        .bind(reviewer.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("count the persona");
    assert_eq!(still_there, 1, "the refused delete removed nothing");

    db.drop_db().await;
}

/// MOD-26 milestone 2 D14: a bind that arrives while a persona delete holds the row waits behind
/// it and, once the delete commits, is refused with `references_no_row`'s sentence (the bind's
/// own `23503` mapping), never a raw foreign-key error.
#[tokio::test(flavor = "multi_thread")]
async fn a_bind_behind_a_persona_delete_gets_references_no_row() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let architect = ids::PERSONA_ARCHITECT;
    let plan = htui_feature_phase(&db.store, "plan").await;

    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::query("DELETE FROM persona WHERE id = $1")
        .bind(architect.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racing delete of an unbound persona");

    let store = db.store.clone();
    let binding = tokio::spawn(async move {
        store
            .update_phase(
                plan.id,
                plan.updated_at,
                htui_core::model::PhasePatch {
                    persona: Some(Some(architect)),
                    ..htui_core::model::PhasePatch::default()
                },
            )
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");

    match binding.await.expect("the bind task") {
        Err(htui_core::store::StoreError::Constraint(text)) => assert_eq!(
            text,
            htui_core::store::references_no_row(
                "step_graph_phase.persona_id",
                architect,
                "persona"
            ),
            "the losing bind reads the store's sentence, never a raw 23503"
        ),
        other => panic!("a bind to a deleted persona is Constraint, got {other:?}"),
    }

    db.drop_db().await;
}

/// MOD-26 milestone 2 D14 (I-9): an unbind that commits after the guarded `DELETE` fired but
/// before the holders are read leaves nothing to name, so `delete_persona` deletes rather than
/// refusing with "bound to 0 phases ()".
///
/// The racer holds `ACCESS EXCLUSIVE` on `project` with its unbind uncommitted: the guard still
/// sees the bind, and the holders query (which joins `project`) parks on the lock until the unbind
/// commits, so its fresh `READ COMMITTED` snapshot sees no holder.
#[tokio::test(flavor = "multi_thread")]
async fn an_unbind_racing_a_persona_delete_lets_it_delete() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let reviewer = ids::PERSONA_REVIEWER;
    let review = htui_feature_phase(&db.store, "review").await;
    sqlx::query("UPDATE step_graph_phase SET persona_id = $1 WHERE id = $2")
        .bind(reviewer.as_uuid())
        .bind(review.id.as_uuid())
        .execute(&db.pool)
        .await
        .expect("bind reviewer to the review phase");

    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN; LOCK TABLE project IN ACCESS EXCLUSIVE MODE")
        .execute(&mut racer)
        .await
        .expect("BEGIN and lock project on the racing connection");
    sqlx::query("UPDATE step_graph_phase SET persona_id = NULL WHERE id = $1")
        .bind(review.id.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racing unbind");

    let store = db.store.clone();
    let deleting = tokio::spawn(async move { store.delete_persona(reviewer).await });

    // Commit only once the delete is parked on the `project` lock, i.e. past its guard.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let parked: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
              WHERE datname = current_database() AND wait_event_type = 'Lock' \
                AND query LIKE '%JOIN project pr%'",
        )
        .fetch_one(&db.pool)
        .await
        .expect("read pg_stat_activity");
        if parked == 1 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the delete never reached the holders query"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");

    match deleting.await.expect("the delete task") {
        Ok(()) => {}
        other => panic!("a persona no phase binds any more is deleted, got {other:?}"),
    }
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM persona WHERE id = $1")
        .bind(reviewer.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("count the persona");
    assert_eq!(left, 0, "the delete removed the persona");

    db.drop_db().await;
}

/// MOD-26 M2 R1 L-3: the guard-then-holders loop is bounded. A holder the guard sees but the
/// holders read cannot name - here a phase whose graph points at no project, which only a session
/// that skips the FK triggers can write - would spin it forever; after three passes it gives up
/// with a `Backend` error and deletes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_persona_delete_gives_up_after_three_passes() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let reviewer = ids::PERSONA_REVIEWER;
    let review = htui_feature_phase(&db.store, "review").await;
    sqlx::query("UPDATE step_graph_phase SET persona_id = $1 WHERE id = $2")
        .bind(reviewer.as_uuid())
        .bind(review.id.as_uuid())
        .execute(&db.pool)
        .await
        .expect("bind reviewer to the review phase");
    let mut skipper = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql(
        "SET session_replication_role = replica; \
         UPDATE step_graph SET project_id = gen_random_uuid() \
          WHERE id = (SELECT graph_id FROM step_graph_phase WHERE persona_id IS NOT NULL LIMIT 1)",
    )
    .execute(&mut skipper)
    .await
    .expect("orphan the holder's graph past its FK");
    skipper.close().await.expect("close the second connection");

    let deleted = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        db.store.delete_persona(reviewer),
    )
    .await
    .expect("delete_persona ends rather than spinning");

    assert_eq!(
        deleted,
        Err(htui_core::store::StoreError::Backend(
            "delete_persona: holders kept changing".to_owned()
        ))
    );
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM persona WHERE id = $1")
        .bind(reviewer.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("count the persona");
    assert_eq!(left, 1, "nothing was deleted");

    db.drop_db().await;
}

/// The `step_graph_phase` row at `position` 0 of the FEAT graph, bound to `persona` through
/// [`update_phase`](htui_core::store::WriteStore::update_phase) on `store`.
async fn bind_feat_first_phase<S: htui_core::store::WriteStore>(
    store: &S,
    persona: htui_core::model::PersonaId,
) -> htui_core::model::StepGraphPhase {
    let first = store
        .phases(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("the FEAT graph's phases read")
        .into_iter()
        .next()
        .expect("the FEAT graph has phases");
    match store
        .update_phase(
            first.id,
            first.updated_at,
            htui_core::model::PhasePatch {
                persona: Some(Some(persona)),
                ..htui_core::model::PhasePatch::default()
            },
        )
        .await
        .expect("binding a fixture persona is a valid edit")
    {
        CasOutcome::Applied(row) => row,
        CasOutcome::Stale(row) => panic!("the token was read a statement ago, got Stale({row:?})"),
    }
}

/// MOD-26 plan D6 (blueprint B-14): `resolve_graph` is inherent on both stores, so the store
/// conformance suite cannot reach it. The same binding on Postgres and on `MemStore::demo()`
/// resolves to the same graph: the bound phase carries the `persona` row, byte for byte, and
/// every other phase carries none.
#[tokio::test(flavor = "multi_thread")]
async fn resolve_graph_carries_the_bound_persona_as_mem_store_does() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let mem = htui_core::store::MemStore::demo();

    let on_pg = bind_feat_first_phase(&db.store, ids::PERSONA_REVIEWER).await;
    let on_mem = bind_feat_first_phase(&mem, ids::PERSONA_REVIEWER).await;
    assert_eq!(
        (on_pg.id, on_pg.persona_id),
        (on_mem.id, on_mem.persona_id),
        "the same phase is bound to the same persona on both stores"
    );
    assert_eq!(on_pg.persona_id, Some(ids::PERSONA_REVIEWER));

    let resolved = db
        .store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("resolve_graph must not fail")
        .expect("FEAT-3's kind has a default graph");
    let reference = mem
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore::resolve_graph")
        .expect("FEAT-3's kind has a default graph");
    let personas = |graph: &htui_core::model::ResolvedGraph| {
        graph
            .phases
            .iter()
            .map(|row| (row.phase.persona_id, row.persona.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        personas(&resolved),
        personas(&reference),
        "phase.persona_id and ResolvedPhase.persona agree on both backends"
    );
    let reviewer = resolved.phases[0]
        .persona
        .as_ref()
        .expect("the bound phase carries its persona");
    assert_eq!(
        (reviewer.id, reviewer.name.as_str()),
        (ids::PERSONA_REVIEWER, "reviewer"),
        "the row the binding names"
    );
    assert!(
        resolved.phases[1..].iter().all(|row| row.persona.is_none()),
        "every other phase carries none"
    );

    db.drop_db().await;
}

/// MOD-138 D10, F7: PgStore's `resolve_graph` carries the graph's edges in `graph_edges` order,
/// the same rows `MemStore::demo()` answers, and each phase's `phase_part` rows, all read in one
/// `REPEATABLE READ` transaction.
#[tokio::test(flavor = "multi_thread")]
async fn resolve_graph_carries_edges_and_parts_as_mem_store_does() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let mem = htui_core::store::MemStore::demo();

    let resolved = db
        .store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("resolve_graph must not fail")
        .expect("FEAT-3's kind has a default graph");
    let reference = mem
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore::resolve_graph")
        .expect("FEAT-3's kind has a default graph");
    let body = db
        .store
        .graph_body(resolved.graph.id)
        .await
        .expect("graph_body must not fail")
        .expect("the graph exists");
    assert!(!resolved.edges.is_empty(), "the seeded graph has edges");
    assert_eq!(
        resolved.edges, body.edges,
        "the edges as `graph_edges` reads them"
    );
    assert_eq!(
        resolved.edges, reference.edges,
        "PgStore and MemStore carry the same edges"
    );
    assert!(
        resolved.phases.iter().all(|row| row.parts.is_empty()),
        "no seeded phase divides"
    );

    // A part planted on one phase is carried on that phase alone.
    let phase = resolved.phases[1].phase.id;
    sqlx::query(
        "INSERT INTO phase_part (phase_id, position, key, title, owned_paths) \
         VALUES ($1, 0, 'api', 'The API', '{src/api}')",
    )
    .bind(phase.as_uuid())
    .execute(&db.pool)
    .await
    .expect("plant a phase_part");
    let resolved = db
        .store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("resolve_graph must not fail")
        .expect("FEAT-3's kind has a default graph");
    assert_eq!(
        resolved.phases[1].parts,
        vec![htui_core::model::PhasePart {
            phase_id: phase,
            position: 0,
            key: "api".to_owned(),
            title: "The API".to_owned(),
            brief: String::new(),
            owned_paths: vec!["src/api".to_owned()],
            acceptance: None,
            agent_id: None,
            model: None,
            persona_id: None,
        }],
        "the planted part"
    );
    assert!(
        resolved
            .phases
            .iter()
            .enumerate()
            .all(|(at, row)| at == 1 || row.parts.is_empty()),
        "every other phase carries none"
    );

    db.drop_db().await;
}

/// MOD-26 plan D1, D5: `fk_step_graph_phase_persona` is `ON DELETE RESTRICT`, so a persona a
/// phase is bound to cannot vanish under the graph (milestone 1 has no delete; this is the raw
/// statement M2's delete will meet).
///
/// The SQLSTATE depends on the server: `23503` (*foreign key violation*) up to Postgres 17, `23001`
/// (*restrict violation*) from 18 on. Both are class `23`, which `map_sqlx` turns into
/// `StoreError::Constraint` either way.
#[tokio::test(flavor = "multi_thread")]
async fn a_bound_persona_cannot_be_deleted() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    bind_feat_first_phase(&db.store, ids::PERSONA_REVIEWER).await;

    let refused = sqlx::query("DELETE FROM persona WHERE id = $1")
        .bind(ids::PERSONA_REVIEWER.as_uuid())
        .execute(&db.pool)
        .await
        .expect_err("a bound persona is not deleted");
    let sqlx::Error::Database(error) = &refused else {
        panic!("a constraint refusal, got {refused:?}");
    };
    assert!(
        matches!(error.code().as_deref(), Some("23503" | "23001")),
        "a foreign key refusal, got {:?}",
        error.code()
    );
    assert_eq!(
        error.constraint(),
        Some("fk_step_graph_phase_persona"),
        "the foreign key refuses, by name"
    );
    let survivors: i64 = sqlx::query_scalar("SELECT count(*) FROM persona WHERE id = $1")
        .bind(ids::PERSONA_REVIEWER.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("count the row");
    assert_eq!(survivors, 1, "the row survives");

    db.drop_db().await;
}
