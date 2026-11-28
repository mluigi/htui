//! The `cache_links` topic of `migrations`.

use super::*;

/// MOD-147 (blueprint T1.3): `CACHE_MIGRATOR` runs before the `schema_version` check
/// (`cache/mod.rs`), so cache 0009 must apply on a populated 0008 mirror. `document` is dropped
/// and recreated in the new shape (the forced rebuild refills it); `project` keeps its rows and
/// gains `owner_workspace_id`. Needs no server and therefore never skips.
#[tokio::test]
async fn cache_0009_applies_over_a_populated_0008_mirror() {
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    let dir = tempfile::tempdir().expect("a temp cache dir");
    let options = SqliteConnectOptions::new()
        .filename(dir.path().join("cache.sqlite"))
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("open the cache file");
    htui_store::CACHE_MIGRATOR
        .run_to(8, &pool)
        .await
        .expect("apply cache 0001 through 0008");
    sqlx::query(
        "INSERT INTO project (id, slug, name, created_by, created_at, updated_at) \
         VALUES ('p1', 'shop-app', 'Shop', 'u1', 1, 1)",
    )
    .execute(&pool)
    .await
    .expect("insert a 0008 project");
    sqlx::query(
        "INSERT INTO document (id, item_id, kind, version, title, body, created_by, created_at) \
         VALUES ('d1', 'i1', 'plan', 1, 't', 'b', 'u1', 1)",
    )
    .execute(&pool)
    .await
    .expect("insert a 0008 document");

    htui_store::CACHE_MIGRATOR
        .run(&pool)
        .await
        .expect("cache 0009 applies over a populated 0008 file");

    let notnull = |table: &'static str, column: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT \"notnull\" FROM pragma_table_info(?1) WHERE name = ?2",
            )
            .bind(table)
            .bind(column)
            .fetch_optional(&pool)
            .await
            .unwrap_or_else(|err| panic!("read {table}.{column}: {err}"))
        }
    };
    assert_eq!(
        notnull("document", "project_id").await,
        Some(1),
        "document.project_id is NOT NULL"
    );
    assert_eq!(
        notnull("document", "item_id").await,
        Some(0),
        "document.item_id is nullable"
    );
    assert_eq!(
        notnull("project", "owner_workspace_id").await,
        Some(0),
        "project.owner_workspace_id exists, nullable"
    );
    let documents: i64 = sqlx::query_scalar("SELECT count(*) FROM document")
        .fetch_one(&pool)
        .await
        .expect("count documents");
    assert_eq!(
        documents, 0,
        "document is recreated empty; the rebuild refills it"
    );
    let projects: i64 = sqlx::query_scalar("SELECT count(*) FROM project")
        .fetch_one(&pool)
        .await
        .expect("count projects");
    assert_eq!(projects, 1, "project keeps its rows");
    for index in [
        "idx_cache_document_item",
        "idx_cache_document_project",
        "idx_cache_project_owner",
    ] {
        let found: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
        )
        .bind(index)
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|err| panic!("look up {index}: {err}"));
        assert_eq!(found, 1, "index {index} exists");
    }

    pool.close().await;
}

/// MOD-139 M1 (plan D2): cache 0010 applies over a populated 0009 mirror, since `CACHE_MIGRATOR`
/// runs before the `schema_version` check. An existing `run_step` row reads `role = 'step'` with
/// no parent and no node key (`role`'s DEFAULT), and `run_plan` exists. Needs no server and
/// therefore never skips.
#[tokio::test]
async fn cache_0010_applies_over_a_populated_0009_mirror() {
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    let dir = tempfile::tempdir().expect("a temp cache dir");
    let options = SqliteConnectOptions::new()
        .filename(dir.path().join("cache.sqlite"))
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("open the cache file");
    htui_store::CACHE_MIGRATOR
        .run_to(9, &pool)
        .await
        .expect("apply cache 0001 through 0009");
    sqlx::query(
        "INSERT INTO run_step (id, run_id, position, phase_name, status, updated_at) \
         VALUES ('s1', 'r1', 0, 'implement', 'done', 1)",
    )
    .execute(&pool)
    .await
    .expect("insert a 0009 run_step");
    htui_store::CACHE_MIGRATOR
        .run(&pool)
        .await
        .expect("cache 0010 applies over a populated 0009 file");

    let (role, parent, key): (String, Option<String>, Option<String>) =
        sqlx::query_as("SELECT role, parent_step_id, node_key FROM run_step WHERE id = 's1'")
            .fetch_one(&pool)
            .await
            .expect("read the kept row");
    assert_eq!(
        (role.as_str(), parent, key),
        ("step", None, None),
        "an existing row is an ordinary step with no parent and no node key"
    );

    sqlx::query(
        "INSERT INTO run_plan (id, run_id, revision, planner_step_id, scope, status, \
         base_position, base_refs, body, digest, created_at, updated_at) \
         VALUES ('p1', 'r1', 0, 's1', 'parts', 'proposed', 1, NULL, '{}', 'sha256:x', 1, 1)",
    )
    .execute(&pool)
    .await
    .expect("insert a run_plan row");
    let (revision, status): (i64, String) =
        sqlx::query_as("SELECT revision, status FROM run_plan WHERE run_id = 'r1'")
            .fetch_one(&pool)
            .await
            .expect("read the plan back");
    assert_eq!((revision, status.as_str()), (0, "proposed"));
    let index: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_cache_run_plan_run'",
    )
    .fetch_one(&pool)
    .await
    .expect("look up the run_plan index");
    assert_eq!(index, 1, "idx_cache_run_plan_run exists");

    pool.close().await;
}

/// MOD-150 M3 T2 (plan D9): cache 0011 applies over a populated 0010 mirror, since
/// `CACHE_MIGRATOR` runs before the `schema_version` check. An existing `item_link` row survives,
/// and `item_artifact_link` exists with its columns, keyed on `id`, without `deleted_at` (a
/// tombstone is a delete in the mirror). Needs no server and therefore never skips.
#[tokio::test]
async fn cache_0011_applies_over_a_populated_0010_mirror() {
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    let dir = tempfile::tempdir().expect("a temp cache dir");
    let options = SqliteConnectOptions::new()
        .filename(dir.path().join("cache.sqlite"))
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("open the cache file");
    htui_store::CACHE_MIGRATOR
        .run_to(10, &pool)
        .await
        .expect("apply cache 0001 through 0010");
    sqlx::query(
        "INSERT INTO item_link (from_item_id, to_item_id, kind, created_at, updated_at) \
         VALUES ('i1', 'i2', 'relates', 1, 1)",
    )
    .execute(&pool)
    .await
    .expect("insert a 0010 item_link");
    htui_store::CACHE_MIGRATOR
        .run(&pool)
        .await
        .expect("cache 0011 applies over a populated 0010 file");

    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM item_link WHERE from_item_id = 'i1'")
        .fetch_one(&pool)
        .await
        .expect("count the kept link");
    assert_eq!(kept, 1, "the 0010 row is kept");

    sqlx::query(
        "INSERT INTO item_artifact_link (id, from_item_id, kind, to_document_id, \
         to_attachment_id, proposed_by_step_id, created_at, updated_at) \
         VALUES ('l1', 'i1', 'implements', 'd1', NULL, 's1', 1, 2)",
    )
    .execute(&pool)
    .await
    .expect("insert an item_artifact_link row");
    let row: (String, String, Option<String>, Option<String>, i64) = sqlx::query_as(
        "SELECT kind, to_document_id, to_attachment_id, proposed_by_step_id, updated_at \
           FROM item_artifact_link WHERE id = 'l1'",
    )
    .fetch_one(&pool)
    .await
    .expect("read the link back");
    assert_eq!(
        row,
        (
            "implements".to_owned(),
            "d1".to_owned(),
            None,
            Some("s1".to_owned()),
            2
        )
    );
    let duplicate = sqlx::query(
        "INSERT INTO item_artifact_link (id, from_item_id, kind, to_document_id, created_at, \
         updated_at) VALUES ('l1', 'i2', 'relates', 'd2', 1, 1)",
    )
    .execute(&pool)
    .await;
    assert!(duplicate.is_err(), "id is the primary key");
    let columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('item_artifact_link') ORDER BY cid")
            .fetch_all(&pool)
            .await
            .expect("list the columns");
    assert_eq!(
        columns,
        [
            "id",
            "from_item_id",
            "kind",
            "to_document_id",
            "to_attachment_id",
            "proposed_by_step_id",
            "created_at",
            "updated_at",
        ],
        "the Postgres columns less deleted_at"
    );

    pool.close().await;
}

/// MOD-130 M1 T5 (D15, plan P7): cache 0014 applies over a populated 0013 mirror, since
/// `CACHE_MIGRATOR` runs before the `schema_version` check. The planted project, item and run
/// survive with the new level columns `NULL` (inherit); `target` exists with the Postgres columns,
/// timestamps as INTEGER microseconds, keyed on `id`. Needs no server and therefore never skips.
#[tokio::test]
async fn cache_0014_applies_over_a_populated_0013_mirror() {
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    let dir = tempfile::tempdir().expect("a temp cache dir");
    let options = SqliteConnectOptions::new()
        .filename(dir.path().join("cache.sqlite"))
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("open the cache file");
    htui_store::CACHE_MIGRATOR
        .run_to(13, &pool)
        .await
        .expect("apply cache 0001 through 0013");
    for plant in [
        "INSERT INTO project (id, slug, name, created_by, created_at, updated_at) \
         VALUES ('p1', 'htui', 'htui', 'u1', 1, 1)",
        "INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, key, title, \
         created_by, created_at, updated_at) \
         VALUES ('i1', 'p1', 'k1', 'FEAT', 1, 'FEAT-1', 'planted', 'u1', 1, 1)",
        "INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id, \
         started_by, queued_at, updated_at) \
         VALUES ('r1', 'p1', 'i1', 'graph', 'auto', 'done', 'b1', 'u1', 1, 1)",
    ] {
        sqlx::query(plant)
            .execute(&pool)
            .await
            .unwrap_or_else(|e| panic!("plant a 0013 row ({plant}): {e}"));
    }
    htui_store::CACHE_MIGRATOR
        .run(&pool)
        .await
        .expect("cache 0014 applies over a populated 0013 file");

    let columns = |table: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(format!(
                "SELECT name FROM pragma_table_info('{table}') ORDER BY cid"
            )))
            .fetch_all(&pool)
            .await
            .unwrap_or_else(|e| panic!("list {table}'s columns: {e}"))
        }
    };
    assert_eq!(
        columns("project").await.last().map(String::as_str),
        Some("target_id"),
        "project gains target_id last"
    );
    assert_eq!(
        columns("item").await.last().map(String::as_str),
        Some("target_id"),
        "item gains target_id last"
    );
    assert!(
        columns("run").await.ends_with(&[
            "target_id".to_owned(),
            "target_source".to_owned(),
            "parent_run_id".to_owned(),
            "parent_step_id".to_owned(),
        ]),
        "run gains target_id and target_source, and only cache 0015's parent pair (MOD-143 S4) \
         after them"
    );

    for (table, id) in [("project", "p1"), ("item", "i1")] {
        let target: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT target_id FROM {table} WHERE id = ?"
        )))
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|e| panic!("read the planted {table}: {e}"));
        assert_eq!(target, None, "the planted {table} survives and inherits");
    }
    let run: (Option<String>, Option<String>) =
        sqlx::query_as("SELECT target_id, target_source FROM run WHERE id = 'r1'")
            .fetch_one(&pool)
            .await
            .expect("read the planted run");
    assert_eq!(
        run,
        (None, None),
        "the planted run survives without a target"
    );

    let target: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT name, type, \"notnull\" FROM pragma_table_info('target') ORDER BY cid",
    )
    .fetch_all(&pool)
    .await
    .expect("list target's columns");
    let target: Vec<(&str, &str, i64)> = target
        .iter()
        .map(|(name, kind, notnull)| (name.as_str(), kind.as_str(), *notnull))
        .collect();
    assert_eq!(
        target,
        [
            ("id", "TEXT", 0),
            ("name", "TEXT", 1),
            ("kind", "TEXT", 1),
            ("locator", "TEXT", 1),
            ("box_id", "TEXT", 0),
            ("probed_at", "INTEGER", 0),
            ("probe_error", "TEXT", 0),
            ("retired_at", "INTEGER", 0),
            ("created_at", "INTEGER", 1),
            ("updated_at", "INTEGER", 1),
            ("image_digest", "TEXT", 0),
            ("probed_by_box_id", "TEXT", 0),
        ],
        "the Postgres columns, UUID and JSONB as TEXT, TIMESTAMPTZ as INTEGER microseconds, \
         cache 0016's image_digest (MOD-44 M1 P12), and cache 0017's probed_by_box_id (MOD-131 \
         M1 P9) last"
    );
    sqlx::query(
        "INSERT INTO target (id, name, kind, created_at, updated_at) \
         VALUES ('t1', 'this box', 'local', 1, 2)",
    )
    .execute(&pool)
    .await
    .expect("insert a target row");
    let locator: String = sqlx::query_scalar("SELECT locator FROM target WHERE id = 't1'")
        .fetch_one(&pool)
        .await
        .expect("read the locator");
    assert_eq!(locator, "{}", "the locator defaults to the empty object");
    let duplicate = sqlx::query(
        "INSERT INTO target (id, name, kind, created_at, updated_at) \
         VALUES ('t1', 'other', 'docker', 1, 1)",
    )
    .execute(&pool)
    .await;
    assert!(duplicate.is_err(), "id is the primary key");

    pool.close().await;
}

/// Inserts `from --kind--> to` straight into `item_link`, live.
async fn insert_link(
    pool: &sqlx::PgPool,
    from: uuid::Uuid,
    to: uuid::Uuid,
    kind: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO item_link (from_item_id, to_item_id, kind) VALUES ($1, $2, $3)")
        .bind(from)
        .bind(to)
        .bind(kind)
        .execute(pool)
        .await
        .map(|_| ())
}

/// MOD-150 (plan D5, D8): 0030 swaps the unnamed kind CHECK for `chk_item_link_kind` with seven
/// kinds, keeps every existing link, and adds two partial unique indexes: one live `parent` and
/// one live `duplicates` per item, a tombstone outside both. Staged at v29, as on a real box.
#[tokio::test]
async fn migration_0030_widens_link_kinds_and_backs_one_parent() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(29, &db.pool)
        .await
        .expect("apply 0001 through 0029");
    let pool = &db.pool;
    let user = insert_user(pool, "mod150").await;
    let pk = plant_project_kind(pool, user, "links").await;
    let mut items = Vec::new();
    for number in 1..=4 {
        items.push(plant_item(pool, pk, number, "open", None, user).await);
    }
    let [a, b, c, d] = items[..] else {
        unreachable!("four items")
    };
    for kind in ["blocked_by", "origin", "relates", "supersedes"] {
        insert_link(pool, a, b, kind)
            .await
            .unwrap_or_else(|err| panic!("plant a v29 {kind} link: {err}"));
    }

    MIGRATOR.run(pool).await.expect("apply 0030");

    let kinds: Vec<String> =
        sqlx::query_scalar("SELECT kind FROM item_link WHERE from_item_id = $1 ORDER BY kind")
            .bind(a)
            .fetch_all(pool)
            .await
            .expect("read the kept links");
    assert_eq!(
        kinds,
        ["blocked_by", "origin", "relates", "supersedes"],
        "every link from before 0030 survives it"
    );
    let old: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_constraint \
          WHERE conrelid = 'item_link'::regclass AND conname = 'item_link_kind_check'",
    )
    .fetch_one(pool)
    .await
    .expect("look up the old CHECK");
    assert_eq!(old, 0, "0001's unnamed kind CHECK is dropped");
    let check: String = sqlx::query_scalar(
        "SELECT pg_get_constraintdef(oid) FROM pg_constraint \
          WHERE conrelid = 'item_link'::regclass AND conname = 'chk_item_link_kind'",
    )
    .fetch_one(pool)
    .await
    .expect("read chk_item_link_kind");
    assert_eq!(
        check,
        "CHECK ((kind = ANY (ARRAY['blocked_by'::text, 'origin'::text, 'relates'::text, \
         'supersedes'::text, 'parent'::text, 'duplicates'::text, 'implements'::text])))",
        "chk_item_link_kind lists LinkKind::ALL in order"
    );
    for (index, kind) in [
        ("uq_item_link_one_parent", "parent"),
        ("uq_item_link_one_canonical", "duplicates"),
    ] {
        let definition: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' AND indexname = $1",
        )
        .bind(index)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|err| panic!("read {index}: {err}"));
        assert_eq!(
            definition,
            format!(
                "CREATE UNIQUE INDEX {index} ON public.item_link USING btree (from_item_id) \
                 WHERE ((kind = '{kind}'::text) AND (deleted_at IS NULL))"
            ),
            "{index} is unique on from_item_id over live {kind} links"
        );
    }

    for (kind, index, first, second) in [
        ("parent", "uq_item_link_one_parent", b, c),
        ("duplicates", "uq_item_link_one_canonical", b, d),
    ] {
        insert_link(pool, a, first, kind)
            .await
            .unwrap_or_else(|err| panic!("the first live {kind} link: {err}"));
        let err = insert_link(pool, a, second, kind)
            .await
            .expect_err("a second live link of a single-valued kind is refused");
        assert_refused_by(err, index, &format!("a second live {kind} link"));
        sqlx::query(
            "UPDATE item_link SET deleted_at = now() WHERE from_item_id = $1 AND kind = $2",
        )
        .bind(a)
        .bind(kind)
        .execute(pool)
        .await
        .unwrap_or_else(|err| panic!("tombstone the {kind} link: {err}"));
        insert_link(pool, a, second, kind)
            .await
            .unwrap_or_else(|err| panic!("a tombstone is outside {index}: {err}"));
    }
    let err = insert_link(pool, c, d, "blocks")
        .await
        .expect_err("a kind outside the list is refused");
    assert_refused_by(err, "chk_item_link_kind", "item_link.kind = 'blocks'");

    db.drop_db().await;
}

/// Inserts an `item_artifact_link` row from `from` with the two targets as given.
async fn insert_artifact_link(
    pool: &sqlx::PgPool,
    from: uuid::Uuid,
    kind: &str,
    document: Option<uuid::Uuid>,
    attachment: Option<uuid::Uuid>,
) -> Result<uuid::Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO item_artifact_link (from_item_id, kind, to_document_id, to_attachment_id) \
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(from)
    .bind(kind)
    .bind(document)
    .bind(attachment)
    .fetch_one(pool)
    .await
}

/// MOD-150 M3 (plan D1): 0034 creates `item_artifact_link` as ANA-35 §7.9 writes it, with its
/// constraints named: the kind CHECK lists `ArtifactLinkKind::ALL`, exactly one target is set,
/// a link is unique over a NULL attachment, the trigger moves `updated_at`, the two indexes
/// exist, and a document's delete takes its links. Staged at v33, as on a real box, over an item
/// and a document written before the migration.
#[tokio::test]
async fn migration_0034_creates_item_artifact_link() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(33, &db.pool)
        .await
        .expect("apply 0001 through 0033");
    let pool = &db.pool;
    let user = insert_user(pool, "mod150m3").await;
    let pk = plant_project_kind(pool, user, "docs").await;
    let item = plant_item(pool, pk, 1, "open", None, user).await;
    let owner = plant_item(pool, pk, 2, "open", None, user).await;
    let document: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO document (project_id, item_id, kind, version, title, body, created_by) \
         VALUES ($1, $2, 'verdict', 1, 'Verdict', '', $3) RETURNING id",
    )
    .bind(pk.0)
    .bind(owner)
    .bind(user)
    .fetch_one(pool)
    .await
    .expect("plant a v33 document");

    MIGRATOR.run_to(34, pool).await.expect("apply 0034");

    let check: String = sqlx::query_scalar(
        "SELECT pg_get_constraintdef(oid) FROM pg_constraint \
          WHERE conrelid = 'item_artifact_link'::regclass \
            AND conname = 'chk_item_artifact_link_kind'",
    )
    .fetch_one(pool)
    .await
    .expect("read chk_item_artifact_link_kind");
    assert_eq!(
        check, "CHECK ((kind = ANY (ARRAY['origin'::text, 'relates'::text, 'implements'::text])))",
        "chk_item_artifact_link_kind lists ArtifactLinkKind::ALL in order"
    );
    for (index, definition) in [
        (
            "idx_item_artifact_link_updated_at",
            "CREATE INDEX idx_item_artifact_link_updated_at ON public.item_artifact_link \
             USING btree (updated_at)",
        ),
        (
            "idx_item_artifact_link_document",
            "CREATE INDEX idx_item_artifact_link_document ON public.item_artifact_link \
             USING btree (to_document_id)",
        ),
        (
            "idx_item_artifact_link_step",
            "CREATE INDEX idx_item_artifact_link_step ON public.item_artifact_link \
             USING btree (proposed_by_step_id)",
        ),
    ] {
        let actual: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' AND indexname = $1",
        )
        .bind(index)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|err| panic!("read {index}: {err}"));
        assert_eq!(actual, definition, "{index} is as D1 writes it");
    }

    let err = insert_artifact_link(pool, item, "implements", None, None)
        .await
        .expect_err("a link with no target is refused");
    assert_refused_by(
        err,
        "chk_item_artifact_link_target",
        "a link with no target",
    );
    let err = insert_artifact_link(
        pool,
        item,
        "implements",
        Some(document),
        Some(uuid::Uuid::now_v7()),
    )
    .await
    .expect_err("a link with two targets is refused");
    assert_refused_by(
        err,
        "chk_item_artifact_link_target",
        "a link with two targets",
    );
    let err = insert_artifact_link(pool, item, "parent", Some(document), None)
        .await
        .expect_err("an item-only kind is refused");
    assert_refused_by(
        err,
        "chk_item_artifact_link_kind",
        "item_artifact_link.kind = 'parent'",
    );

    let link = insert_artifact_link(pool, item, "implements", Some(document), None)
        .await
        .expect("a link to the v33 document");
    let err = insert_artifact_link(pool, item, "implements", Some(document), None)
        .await
        .expect_err("the same link twice is refused");
    assert_refused_by(
        err,
        "uq_item_artifact_link",
        "the same link twice, the NULL attachments not distinct",
    );
    insert_artifact_link(pool, item, "relates", Some(document), None)
        .await
        .expect("another kind to the same document is another link");

    sqlx::query("UPDATE item_artifact_link SET updated_at = '2000-01-01T00:00:00Z' WHERE id = $1")
        .bind(link)
        .execute(pool)
        .await
        .expect("backdate the link");
    let backdated: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM item_artifact_link WHERE id = $1")
            .bind(link)
            .fetch_one(pool)
            .await
            .expect("read the backdated stamp");
    sqlx::query("UPDATE item_artifact_link SET deleted_at = now() WHERE id = $1")
        .bind(link)
        .execute(pool)
        .await
        .expect("tombstone the link");
    let moved: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM item_artifact_link WHERE id = $1")
            .bind(link)
            .fetch_one(pool)
            .await
            .expect("read the moved stamp");
    assert!(
        moved > backdated,
        "trg_item_artifact_link_updated_at moves updated_at on an update ({backdated} -> {moved})"
    );

    sqlx::query("DELETE FROM document WHERE id = $1")
        .bind(document)
        .execute(pool)
        .await
        .expect("delete the document");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM item_artifact_link")
        .fetch_one(pool)
        .await
        .expect("count the links");
    assert_eq!(left, 0, "a document's delete takes its links");

    db.drop_db().await;
}

/// MOD-147 (blueprint T3.10): 0026 writes no scope row, so the bootstrap gives every workspace
/// that predates it one — `@<slug>`, type `workspace`, owned by the workspace, seeded with the one
/// `WS` kind and the ten templates — and a second pass adds nothing. Staged at v25, as on a real
/// box, with two workspaces written before the migration.
#[tokio::test]
async fn bootstrap_gives_every_existing_workspace_one_scope_row() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(25, &db.pool)
        .await
        .expect("apply 0001 through 0025");
    let pool = &db.pool;
    let user = insert_user(pool, "mod147").await;
    // `shop` gets a name that differs from its slug, so the name check tells them apart.
    let shop = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO workspace (id, slug, name, created_by) VALUES ($1, 'shop', 'Shop Floor', $2)",
    )
    .bind(shop)
    .bind(user)
    .execute(pool)
    .await
    .expect("insert workspace `shop`");
    let lab = insert_workspace(pool, user, "lab").await;
    MIGRATOR.run(pool).await.expect("apply 0026");

    for pass in ["first", "second"] {
        db.store
            .seed_if_empty_as("mod147")
            .await
            .unwrap_or_else(|err| panic!("the {pass} bootstrap pass: {err}"));
        for (workspace, slug, workspace_name) in [(shop, "shop", "Shop Floor"), (lab, "lab", "lab")]
        {
            let rows: Vec<(uuid::Uuid, String, String, String)> = sqlx::query_as(
                "SELECT id, slug, name, type FROM project WHERE owner_workspace_id = $1",
            )
            .bind(workspace)
            .fetch_all(pool)
            .await
            .expect("read the scope rows");
            assert_eq!(
                rows.len(),
                1,
                "{pass} pass: workspace `{slug}` has exactly one scope row"
            );
            let (scope, scope_slug, name, project_type) = rows[0].clone();
            assert_eq!(
                (scope_slug.as_str(), name.as_str(), project_type.as_str()),
                (format!("@{slug}").as_str(), workspace_name, "workspace"),
                "{pass} pass: `@<slug>`, the workspace's name, type `workspace`"
            );
            let kinds: Vec<String> =
                sqlx::query_scalar("SELECT prefix FROM item_kind WHERE project_id = $1")
                    .bind(scope)
                    .fetch_all(pool)
                    .await
                    .expect("read the scope row's kinds");
            assert_eq!(kinds, ["WS"], "{pass} pass: one `WS` kind");
            let templates: i64 =
                sqlx::query_scalar("SELECT count(*) FROM prompt_template WHERE project_id = $1")
                    .bind(scope)
                    .fetch_one(pool)
                    .await
                    .expect("count the scope row's templates");
            assert_eq!(templates, 10, "{pass} pass: the ten default templates");
            let members: i64 =
                sqlx::query_scalar("SELECT count(*) FROM workspace_project WHERE project_id = $1")
                    .bind(scope)
                    .fetch_one(pool)
                    .await
                    .expect("count the scope row's memberships");
            assert_eq!(members, 0, "{pass} pass: a scope row joins no workspace");
        }
    }

    db.drop_db().await;
}

/// MOD-149 plan D1: 0035 turns `requirement.key` into a stored column, keeping every value, and
/// re-letters a workspace scope row's keys `W-`; `number` becomes nullable beside the new
/// `refines_id` and `child_number`, and `requirement_child_counter` is created. Staged at v34, as
/// on a real box.
#[tokio::test]
async fn migration_0035_stores_keys_and_letters_scope_rows() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(34, &db.pool)
        .await
        .expect("apply 0001 through 0034");
    let pool = &db.pool;
    let user = insert_user(pool, "mod149").await;
    let (project, _) = plant_project_kind(pool, user, "shop-app").await;
    let workspace = insert_workspace(pool, user, "shop").await;
    let scope = try_scope_row(pool, user, workspace, "@shop")
        .await
        .expect("plant the scope row");
    let mut planted = Vec::new();
    for (owner, code) in [(project, "ENT"), (scope, "ORCH")] {
        let area = insert_requirement_area(pool, owner, code).await;
        // v34's `key` is generated: the insert names no key.
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO requirement (id, project_id, area_id, area_code, number, body, priority, \
                                      created_by) VALUES ($1, $2, $3, $4, 1, 'b', 'must', $5)",
        )
        .bind(id)
        .bind(owner)
        .bind(area)
        .bind(code)
        .bind(user)
        .execute(pool)
        .await
        .unwrap_or_else(|err| panic!("insert a v34 requirement in {code}: {err}"));
        planted.push(id);
    }

    MIGRATOR.run(pool).await.expect("apply 0035");

    for (id, expected, what) in [
        (
            planted[0],
            "R-ENT-1",
            "a project's requirement keeps its key",
        ),
        (
            planted[1],
            "W-ORCH-1",
            "a scope row's requirement is re-lettered W-",
        ),
    ] {
        let key: String = sqlx::query_scalar("SELECT key FROM requirement WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .expect("read the key");
        assert_eq!(key, expected, "{what}");
    }
    let generated: String = sqlx::query_scalar(
        "SELECT is_generated::text FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = 'requirement' AND column_name = 'key'",
    )
    .fetch_one(pool)
    .await
    .expect("read requirement.key's column");
    assert_eq!(
        generated, "NEVER",
        "requirement.key is stored, not generated"
    );
    for (column, nullable) in [
        ("key", "NO"),
        ("number", "YES"),
        ("refines_id", "YES"),
        ("child_number", "YES"),
    ] {
        assert_eq!(
            column_nullable(pool, "requirement", column)
                .await
                .as_deref(),
            Some(nullable),
            "requirement.{column} exists with is_nullable {nullable}"
        );
    }
    assert_eq!(
        column_nullable(pool, "requirement_child_counter", "last_value")
            .await
            .as_deref(),
        Some("NO"),
        "requirement_child_counter exists"
    );

    db.drop_db().await;
}

/// MOD-149 plan D1: 0035's CHECKs and uniques tie a key's shape to the row: a nested child names
/// its parent and has no number, a key is `R-`/`W-` shaped and unique per project, a child number
/// is unique per parent, and every row writes its key. Deleting a project that holds a nested
/// child succeeds: the parent's `ON DELETE SET NULL` meets no surviving child.
#[tokio::test]
async fn migration_0035_checks_tie_the_key_shape() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let (project, _) = plant_project_kind(pool, user, "keys").await;
    let area = insert_requirement_area(pool, project, "ENT").await;
    let parent = try_requirement(
        pool,
        project,
        area,
        "ENT",
        Some(1),
        "R-ENT-1",
        None,
        None,
        user,
    )
    .await
    .expect("a top-level requirement lands");
    try_requirement(
        pool,
        project,
        area,
        "ENT",
        None,
        "R-ENT-1.1",
        Some(parent),
        Some(1),
        user,
    )
    .await
    .expect("a nested child lands");

    assert_refused(
        try_requirement(
            pool,
            project,
            area,
            "ENT",
            None,
            "R-ENT-1.2",
            None,
            Some(2),
            user,
        )
        .await,
        "23514",
        "chk_requirement_child_refines",
        "a child number without a parent",
    );
    assert_refused(
        try_requirement(
            pool,
            project,
            area,
            "ENT",
            Some(2),
            "R-ENT-1.2",
            Some(parent),
            Some(2),
            user,
        )
        .await,
        "23514",
        "chk_requirement_number_or_child",
        "both a number and a child number",
    );
    assert_refused(
        try_requirement(
            pool,
            project,
            area,
            "ENT",
            Some(2),
            "X-ENT-2",
            None,
            None,
            user,
        )
        .await,
        "23514",
        "chk_requirement_key_shape",
        "a key with neither R- nor W-",
    );
    assert_refused(
        try_requirement(
            pool,
            project,
            area,
            "ENT",
            Some(3),
            "R-ENT-1",
            None,
            None,
            user,
        )
        .await,
        "23505",
        "uq_requirement_key",
        "a second row with the project's key",
    );
    assert_refused(
        try_requirement(
            pool,
            project,
            area,
            "ENT",
            None,
            "R-ENT-1.9",
            Some(parent),
            Some(1),
            user,
        )
        .await,
        "23505",
        "uq_requirement_child",
        "a second child number 1 under one parent",
    );
    let err = sqlx::query(
        "INSERT INTO requirement (project_id, area_id, area_code, number, body, priority, \
                                  created_by) VALUES ($1, $2, 'ENT', 4, 'b', 'must', $3)",
    )
    .bind(project)
    .bind(area)
    .bind(user)
    .execute(pool)
    .await
    .expect_err("an insert without a key is refused");
    assert_eq!(
        err.as_database_error()
            .and_then(|e| e.code())
            .map(|c| c.into_owned())
            .as_deref(),
        Some("23502"),
        "key is NOT NULL: {err}"
    );

    sqlx::query("DELETE FROM project WHERE id = $1")
        .bind(project)
        .execute(pool)
        .await
        .expect("a project holding a nested child is deleted whole");

    db.drop_db().await;
}

/// MOD-159 M1 (plan D2): 0036 creates `indexer_lease`, one row per Qdrant collection, keyed by an
/// `IndexedCollection::name`. The `CHECK` takes `htui_global` and `htui_ws_` followed by a simple
/// (32 lowercase hex) workspace UUID, and refuses the legacy `htui_concepts_v2` and every other
/// spelling of a workspace UUID. No foreign key: a lease names a box that need not exist.
#[tokio::test]
async fn migration_0036_creates_indexer_lease() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;

    let columns: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT column_name::text, data_type::text, is_nullable::text \
           FROM information_schema.columns \
          WHERE table_schema = 'public' AND table_name = 'indexer_lease' \
          ORDER BY ordinal_position",
    )
    .fetch_all(pool)
    .await
    .expect("read indexer_lease's columns");
    let expected: Vec<(String, String, String)> = [
        ("collection", "text", "NO"),
        ("lease_owner", "uuid", "YES"),
        ("lease_box_id", "uuid", "YES"),
        ("lease_expires_at", "timestamp with time zone", "YES"),
        ("pass_requested_at", "timestamp with time zone", "YES"),
    ]
    .into_iter()
    .map(|(name, kind, nullable)| (name.to_owned(), kind.to_owned(), nullable.to_owned()))
    .collect();
    assert_eq!(columns, expected, "indexer_lease is as plan D2 writes it");
    let foreign_keys: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_constraint \
          WHERE conrelid = 'indexer_lease'::regclass AND contype = 'f'",
    )
    .fetch_one(pool)
    .await
    .expect("count indexer_lease's foreign keys");
    assert_eq!(
        foreign_keys, 0,
        "no FK to workspace or box: a deleted one leaves the row inert"
    );

    let workspace = format!("htui_ws_{}", uuid::Uuid::now_v7().simple());
    for accepted in ["htui_global", workspace.as_str()] {
        sqlx::query(
            "INSERT INTO indexer_lease (collection, lease_owner, lease_box_id, lease_expires_at) \
             VALUES ($1, $2, $3, clock_timestamp())",
        )
        .bind(accepted)
        .bind(uuid::Uuid::now_v7())
        .bind(uuid::Uuid::now_v7())
        .execute(pool)
        .await
        .unwrap_or_else(|err| panic!("`{accepted}` names a collection: {err}"));
    }
    let hyphenated = format!("htui_ws_{}", uuid::Uuid::now_v7().hyphenated());
    let upper = format!(
        "htui_ws_{}",
        uuid::Uuid::now_v7().simple().to_string().to_uppercase()
    );
    for refused in [
        "htui_concepts_v2",
        "htui_ws_",
        "htui_global_",
        "xhtui_global",
        hyphenated.as_str(),
        upper.as_str(),
    ] {
        let err = sqlx::query("INSERT INTO indexer_lease (collection) VALUES ($1)")
            .bind(refused)
            .execute(pool)
            .await
            .expect_err("only an IndexedCollection name is a key");
        assert_eq!(
            err.as_database_error()
                .and_then(|e| e.code())
                .map(|c| c.into_owned())
                .as_deref(),
            Some("23514"),
            "`{refused}` is refused by the CHECK: {err}"
        );
    }

    let comment: Option<String> =
        sqlx::query_scalar("SELECT obj_description('indexer_lease'::regclass, 'pg_class')")
            .fetch_one(pool)
            .await
            .expect("read indexer_lease's comment");
    assert!(
        comment.is_some_and(|text| text.contains("MOD-159") && text.contains("Not mirrored")),
        "the table says what it is and that the cache has no copy"
    );

    db.drop_db().await;
}

/// Inserts an `integration` record of `run` in `repo` at `state` with `refusal`, `mode` given.
async fn insert_integration(
    pool: &sqlx::PgPool,
    (run, repo, project): (uuid::Uuid, uuid::Uuid, uuid::Uuid),
    mode: &str,
    state: &str,
    refusal: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO integration (run_id, repo_id, project_id, mode, remote, target_branch, \
                                  state, refusal) \
         VALUES ($1, $2, $3, $4, 'git@example.invalid:core.git', 'main', $5, $6)",
    )
    .bind(run)
    .bind(repo)
    .bind(project)
    .bind(mode)
    .bind(state)
    .bind(refusal)
    .execute(pool)
    .await
    .map(|_| ())
}

/// MOD-133 M1 (plan D2, D5): 0039 adds `repo.integrate` (NULL on every existing repo, one of the
/// three modes or nothing) and creates `integration` keyed `(run_id, repo_id)`: `mode` never
/// `local`, `state` one of the six, `refusal` set exactly when `refused`, the trigger moves
/// `updated_at`, the two indexes exist, and a record goes with its run and with its project (a
/// project delete is not refused by `repo_id`'s key). Staged at v38, as on a real box, over a repo
/// and a run written before the migration.
#[tokio::test]
async fn migration_0039_creates_integration() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(38, &db.pool)
        .await
        .expect("apply 0001 through 0038");
    let pool = &db.pool;
    let user = insert_user(pool, "mod133").await;
    let (project, _) = plant_project_kind(pool, user, "landed").await;
    let box_id = insert_box(pool, user).await;
    let repo: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO repo (project_id, name, remote_url) \
         VALUES ($1, 'core', 'git@example.invalid:core.git') RETURNING id",
    )
    .bind(project)
    .fetch_one(pool)
    .await
    .expect("plant a v38 repo");
    let run = insert_run(pool, project, "graph", "done", box_id, user).await;

    MIGRATOR.run_to(39, pool).await.expect("apply 0039");

    let integrate: Option<String> = sqlx::query_scalar("SELECT integrate FROM repo WHERE id = $1")
        .bind(repo)
        .fetch_one(pool)
        .await
        .expect("read repo.integrate");
    assert_eq!(
        integrate, None,
        "an existing repo is on its project's default"
    );
    for mode in ["local", "push", "pull_request"] {
        sqlx::query("UPDATE repo SET integrate = $2 WHERE id = $1")
            .bind(repo)
            .bind(mode)
            .execute(pool)
            .await
            .unwrap_or_else(|err| panic!("`{mode}` is a mode: {err}"));
    }
    let err = sqlx::query("UPDATE repo SET integrate = 'merge' WHERE id = $1")
        .bind(repo)
        .execute(pool)
        .await
        .expect_err("an unknown mode is refused");
    assert_refused_by(err, "chk_repo_integrate", "repo.integrate = 'merge'");

    let columns: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT column_name::text, data_type::text, is_nullable::text \
           FROM information_schema.columns \
          WHERE table_schema = 'public' AND table_name = 'integration' \
          ORDER BY ordinal_position",
    )
    .fetch_all(pool)
    .await
    .expect("read integration's columns");
    let expected: Vec<(String, String, String)> = [
        ("run_id", "uuid", "NO"),
        ("repo_id", "uuid", "NO"),
        ("project_id", "uuid", "NO"),
        ("mode", "text", "NO"),
        ("remote", "text", "NO"),
        ("target_branch", "text", "NO"),
        ("state", "text", "NO"),
        ("refusal", "text", "YES"),
        ("landed_hash", "text", "YES"),
        ("pr_ref", "text", "YES"),
        ("pr_url", "text", "YES"),
        ("lease_box_id", "uuid", "YES"),
        ("lease_owner", "uuid", "YES"),
        ("lease_expires_at", "timestamp with time zone", "YES"),
        ("created_at", "timestamp with time zone", "NO"),
        ("updated_at", "timestamp with time zone", "NO"),
    ]
    .into_iter()
    .map(|(name, kind, nullable)| (name.to_owned(), kind.to_owned(), nullable.to_owned()))
    .collect();
    assert_eq!(columns, expected, "integration is as plan D5 writes it");
    for (index, definition) in [
        (
            "idx_integration_updated_at",
            "CREATE INDEX idx_integration_updated_at ON public.integration USING btree (updated_at)",
        ),
        (
            "idx_integration_pending",
            "CREATE INDEX idx_integration_pending ON public.integration USING btree (run_id) \
             WHERE (state = 'pending'::text)",
        ),
    ] {
        let actual: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' AND indexname = $1",
        )
        .bind(index)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|err| panic!("read {index}: {err}"));
        assert_eq!(actual, definition, "{index} is as D5 writes it");
    }

    let key = (run, repo, project);
    let err = insert_integration(pool, key, "local", "pending", None)
        .await
        .expect_err("a `local` record is refused");
    assert_refused_by(err, "chk_integration_mode", "integration.mode = 'local'");
    let err = insert_integration(pool, key, "push", "merged", None)
        .await
        .expect_err("an unknown state is refused");
    assert_refused_by(err, "chk_integration_state", "integration.state = 'merged'");
    let err = insert_integration(pool, key, "push", "refused", None)
        .await
        .expect_err("a refusal without its reason is refused");
    assert_refused_by(err, "chk_integration_refusal", "refused with no refusal");
    let err = insert_integration(pool, key, "push", "pending", Some("no_target_branch: main"))
        .await
        .expect_err("a reason on a pending record is refused");
    assert_refused_by(err, "chk_integration_refusal", "pending with a refusal");
    for state in ["landed", "pr_open", "pr_merged", "pr_closed"] {
        let err = insert_integration(pool, key, "push", state, Some("why"))
            .await
            .expect_err("a reason off `refused` is refused");
        assert_refused_by(err, "chk_integration_refusal", "a reason off `refused`");
    }
    insert_integration(pool, key, "push", "pending", None)
        .await
        .expect("a pending push record");
    let err = insert_integration(pool, key, "pull_request", "pending", None)
        .await
        .expect_err("a second record of the run and repo is refused");
    assert_refused_by(err, "integration_pkey", "the same (run, repo) twice");

    sqlx::query("UPDATE integration SET updated_at = '2000-01-01T00:00:00Z' WHERE run_id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect("backdate the record");
    sqlx::query(
        "UPDATE integration SET state = 'refused', refusal = 'not_on_target: 1111111 is not on \
         main', lease_box_id = $2 WHERE run_id = $1",
    )
    .bind(run)
    .bind(box_id)
    .execute(pool)
    .await
    .expect("refuse the record");
    let moved: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM integration WHERE run_id = $1")
            .bind(run)
            .fetch_one(pool)
            .await
            .expect("read the moved stamp");
    assert!(
        moved
            > "2000-01-01T00:00:00Z"
                .parse::<chrono::DateTime<chrono::Utc>>()
                .expect("a timestamp"),
        "trg_integration_updated_at moves updated_at on an update"
    );

    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect("delete the run");
    assert_eq!(
        common::count(pool, "integration").await,
        0,
        "a run's delete takes its records"
    );
    let other = insert_run(pool, project, "graph", "done", box_id, user).await;
    insert_integration(pool, (other, repo, project), "push", "pending", None)
        .await
        .expect("a record of another run");
    sqlx::query("DELETE FROM project WHERE id = $1")
        .bind(project)
        .execute(pool)
        .await
        .expect("a project delete is not refused by the record's repo key");
    assert_eq!(
        common::count(pool, "integration").await,
        0,
        "a project's delete takes its records"
    );

    db.drop_db().await;
}
