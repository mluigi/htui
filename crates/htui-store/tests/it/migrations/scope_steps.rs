//! The `scope_steps` topic of `migrations`.

use super::*;

/// Inserts a `document` in the 0026 shape: `project_id` on every row, `item_id` only on an item
/// document. The result is the statement's, so a refusal can be asserted.
async fn try_document(
    pool: &sqlx::PgPool,
    project: uuid::Uuid,
    item: Option<uuid::Uuid>,
    kind: &str,
    version: i32,
    user: uuid::Uuid,
) -> Result<uuid::Uuid, sqlx::Error> {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO document (id, project_id, item_id, kind, version, title, body, created_by) \
         VALUES ($1, $2, $3, $4, $5, 't', 'b', $6)",
    )
    .bind(id)
    .bind(project)
    .bind(item)
    .bind(kind)
    .bind(version)
    .bind(user)
    .execute(pool)
    .await
    .map(|_| id)
}

/// MOD-147 (plan D2, D8): 0026 backfills `document.project_id` from the item, keeps `item_id`,
/// makes `project_id` NOT NULL and `item_id` nullable, adds `project.owner_workspace_id` and
/// renames `workspace_box_path.root_path` to `folder_path`. It writes no scope row: those are the
/// bootstrap's (code, `htui_core::seed`), not the migration's. Staged at v25, as on a real box.
#[tokio::test]
async fn migration_0026_backfills_document_project_and_keeps_item() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(25, &db.pool)
        .await
        .expect("apply 0001 through 0025");
    let pool = &db.pool;
    let user = insert_user(pool, "mod147").await;
    insert_workspace(pool, user, "shop").await;
    let pk = plant_project_kind(pool, user, "shop-app").await;
    let item = plant_item(pool, pk, 1, "open", None, user).await;
    let mut documents = Vec::new();
    for version in [1, 2] {
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO document (id, item_id, kind, version, title, body, created_by) \
             VALUES ($1, $2, 'plan', $3, 'p', 'b', $4)",
        )
        .bind(id)
        .bind(item)
        .bind(version)
        .bind(user)
        .execute(pool)
        .await
        .unwrap_or_else(|err| panic!("insert a v25 document v{version}: {err}"));
        documents.push(id);
    }

    MIGRATOR.run(pool).await.expect("apply 0026");

    for id in documents {
        let (project, owner_item): (uuid::Uuid, Option<uuid::Uuid>) =
            sqlx::query_as("SELECT project_id, item_id FROM document WHERE id = $1")
                .bind(id)
                .fetch_one(pool)
                .await
                .expect("read the backfilled document");
        assert_eq!(
            (project, owner_item),
            (pk.0, Some(item)),
            "a document from before 0026 names its item's project and keeps its item"
        );
    }
    for (table, column, nullable) in [
        ("document", "project_id", "NO"),
        ("document", "item_id", "YES"),
        ("project", "owner_workspace_id", "YES"),
        ("workspace_box_path", "folder_path", "NO"),
    ] {
        assert_eq!(
            column_nullable(pool, table, column).await.as_deref(),
            Some(nullable),
            "{table}.{column} exists with is_nullable {nullable}"
        );
    }
    assert_eq!(
        column_nullable(pool, "workspace_box_path", "root_path").await,
        None,
        "workspace_box_path.root_path is renamed, not kept"
    );
    let scope_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM project WHERE owner_workspace_id IS NOT NULL")
            .fetch_one(pool)
            .await
            .expect("count scope rows");
    assert_eq!(
        scope_rows, 0,
        "0026 writes no scope row: the bootstrap does (MOD-147 T3)"
    );

    db.drop_db().await;
}

/// MOD-147 (plan D3): two CHECKs tie `owner_workspace_id` set, type `workspace` and an `@` slug
/// together; one scope row per workspace; an item document's `project_id` must be its item's.
#[tokio::test]
async fn migration_0026_checks_refuse_a_half_scope_row() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let workspace = insert_workspace(pool, user, "shop").await;

    assert_refused(
        sqlx::query("INSERT INTO project (slug, name, created_by) VALUES ('@x', 'x', $1)")
            .bind(user)
            .execute(pool)
            .await,
        "23514",
        "chk_project_scope_slug",
        "a user project with an @ slug",
    );
    assert_refused(
        sqlx::query(
            "INSERT INTO project (slug, name, type, created_by) VALUES ('x', 'x', 'workspace', $1)",
        )
        .bind(user)
        .execute(pool)
        .await,
        "23514",
        "chk_project_scope_row",
        "a workspace-typed project without an owner",
    );
    try_scope_row(pool, user, workspace, "@shop")
        .await
        .expect("a whole scope row lands");
    assert_refused(
        try_scope_row(pool, user, workspace, "@shop-again").await,
        "23505",
        "uq_project_owner_workspace",
        "a second scope row for one workspace",
    );

    let (here, kind) = plant_project_kind(pool, user, "here").await;
    let (there, _) = plant_project_kind(pool, user, "there").await;
    let item = plant_item(pool, (here, kind), 1, "open", None, user).await;
    assert_refused(
        try_document(pool, there, Some(item), "plan", 1, user).await,
        "23503",
        "fk_document_item_project",
        "an item document naming another project",
    );
    try_document(pool, here, Some(item), "plan", 1, user)
        .await
        .expect("an item document naming its item's project lands");

    db.drop_db().await;
}

/// MOD-147 (ANA-35 D2): owner documents (`item_id` NULL) version per (owner, kind) under
/// `uq_document_owner_kind_version`, which is NULLS NOT DISTINCT, so two owner v1s collide; an
/// item document of the same kind and version beside them does not.
#[tokio::test]
async fn migration_0026_versions_owner_documents_per_owner_and_kind() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let pk = plant_project_kind(pool, user, "owner").await;
    let item = plant_item(pool, pk, 1, "open", None, user).await;

    try_document(pool, pk.0, None, "goals", 1, user)
        .await
        .expect("an owner document v1 lands");
    assert_refused(
        try_document(pool, pk.0, None, "goals", 1, user).await,
        "23505",
        "uq_document_owner_kind_version",
        "a second owner `goals` v1",
    );
    try_document(pool, pk.0, None, "goals", 2, user)
        .await
        .expect("an owner document v2 lands");
    try_document(pool, pk.0, Some(item), "goals", 1, user)
        .await
        .expect("an item document `goals` v1 of the same project lands");

    db.drop_db().await;
}

/// MOD-147 (plan D3): `@` slugs and the type `workspace` are reserved for scope rows, so 0026
/// refuses a database whose projects already use either, naming them (and nothing else), and the
/// transaction leaves the database at v25.
#[tokio::test]
async fn migration_0026_refuses_a_reserved_slug_naming_the_projects() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(25, &db.pool)
        .await
        .expect("apply 0001 through 0025");
    let pool = &db.pool;
    let user = insert_user(pool, "mod147").await;
    insert_project(pool, user, "@legacy").await;
    let typed = insert_project(pool, user, "typed-as-workspace").await;
    sqlx::query("UPDATE project SET type = 'workspace' WHERE id = $1")
        .bind(typed)
        .execute(pool)
        .await
        .expect("type a v25 project workspace");
    insert_project(pool, user, "ordinary-shop").await;

    let err = MIGRATOR
        .run_to(26, pool)
        .await
        .expect_err("a reserved slug refuses 0026");
    let text = err.to_string();
    assert!(
        text.contains("MOD-147") && text.contains("@legacy") && text.contains("typed-as-workspace"),
        "the refusal names the migration and both projects, got {text}"
    );
    assert!(
        !text.contains("ordinary-shop"),
        "a project using neither is not named, got {text}"
    );
    assert_eq!(
        common::count(pool, "_sqlx_migrations").await,
        25,
        "the refused migration is not recorded"
    );
    assert_eq!(
        column_nullable(pool, "document", "project_id").await,
        None,
        "nothing of 0026 applied"
    );

    db.drop_db().await;
}

/// MOD-147 (plan D6 as amended, A1): deleting a workspace cascades its scope row and everything
/// the row owns (graph, phase, kind, template, owner document). `item_kind.default_graph_id` is
/// NO ACTION, and the one statement removes both ends, so it does not trip.
#[tokio::test]
async fn migration_0026_deleting_a_workspace_cascades_its_scope_row() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let workspace = insert_workspace(pool, user, "shop").await;
    let scope = try_scope_row(pool, user, workspace, "@shop")
        .await
        .expect("a scope row lands");
    let graph = insert_graph(pool, scope, "ws").await;
    insert_phase(pool, graph, 0, "plan", 1, 0).await;
    sqlx::query(
        "INSERT INTO item_kind (project_id, prefix, name, default_graph_id) \
         VALUES ($1, 'WS', 'workspace', $2)",
    )
    .bind(scope)
    .bind(graph)
    .execute(pool)
    .await
    .expect("insert the scope row's kind");
    sqlx::query(
        "INSERT INTO prompt_template (project_id, name, version, body, created_by) \
         VALUES ($1, 'plan', 1, 'b', $2)",
    )
    .bind(scope)
    .bind(user)
    .execute(pool)
    .await
    .expect("insert the scope row's template");
    try_document(pool, scope, None, "goals", 1, user)
        .await
        .expect("an owner document on the scope row lands");

    sqlx::query("DELETE FROM workspace WHERE id = $1")
        .bind(workspace)
        .execute(pool)
        .await
        .expect("deleting the workspace cascades");

    for (table, sql) in [
        ("project", "SELECT count(*) FROM project WHERE id = $1"),
        (
            "step_graph",
            "SELECT count(*) FROM step_graph WHERE project_id = $1",
        ),
        (
            "item_kind",
            "SELECT count(*) FROM item_kind WHERE project_id = $1",
        ),
        (
            "prompt_template",
            "SELECT count(*) FROM prompt_template WHERE project_id = $1",
        ),
        (
            "document",
            "SELECT count(*) FROM document WHERE project_id = $1",
        ),
    ] {
        let left: i64 = sqlx::query_scalar(sql)
            .bind(scope)
            .fetch_one(pool)
            .await
            .unwrap_or_else(|err| panic!("count {table}: {err}"));
        assert_eq!(
            left, 0,
            "the scope row's {table} rows went with the workspace"
        );
    }
    let phases: i64 =
        sqlx::query_scalar("SELECT count(*) FROM step_graph_phase WHERE graph_id = $1")
            .bind(graph)
            .fetch_one(pool)
            .await
            .expect("count the graph's phases");
    assert_eq!(phases, 0, "the scope row's phases went with its graph");

    db.drop_db().await;
}

/// MOD-139 plan D1 (blueprint §T1.2 rows 3, 5-8, P-2): `0029_divided_fanout.sql`'s four
/// `run_step` CHECKs and the parent foreign key. A planner, a part under it with a key, and the
/// stage rows at -1 and -3 are admitted. A stage outside -4..-1 (0033 widened 0029's -3..-1 to
/// take MOD-164's capture stage at -4), a stage with an unknown or a NULL key, a `step` at a
/// negative position, a part missing its parent or its key, an unknown role,
/// an unknown parent, a parent of another run (MOD-139 M1 F1: the foreign key is
/// `(run_id, parent_step_id)`) and a step that is its own parent (MOD-139 M1 R1: the foreign key
/// alone would pass it, since it is checked once the row is in) are each refused by the one rule
/// that names them.
#[cfg(feature = "demo")]
#[tokio::test]
async fn the_0029_step_role_checks_refuse_what_they_name() {
    use htui_core::fixtures::ids;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let pool = &db.pool;
    let run = ids::RUN_1.as_uuid();

    let planner = insert_role_step(pool, run, 70, "planner", None, None)
        .await
        .expect("a planner is admitted");
    insert_role_step(pool, run, 71, "part", Some(planner), Some("implement/api"))
        .await
        .expect("a part with its parent and key is admitted");
    insert_role_step(pool, run, -1, "stage", None, Some("collect"))
        .await
        .expect("the collect stage at -1 is admitted");
    insert_role_step(pool, run, -3, "stage", None, Some("pick"))
        .await
        .expect("the pick stage at -3 is admitted");
    insert_role_step(pool, run, -5, "stage", None, Some("revalidate"))
        .await
        .expect("the revalidate stage at -5 is admitted (0051)");
    let stored: (String, Option<uuid::Uuid>, Option<String>) = sqlx::query_as(
        "SELECT role, parent_step_id, node_key FROM run_step WHERE run_id = $1 AND position = 71",
    )
    .bind(run)
    .fetch_one(pool)
    .await
    .expect("read the part back");
    assert_eq!(
        stored,
        (
            "part".to_owned(),
            Some(planner),
            Some("implement/api".to_owned())
        ),
        "the part reads back as written"
    );

    for (position, role, parent, key, constraint, what) in [
        (
            -6,
            "stage",
            None,
            Some("pick"),
            "chk_run_step_stage",
            "a stage at -6",
        ),
        (
            0,
            "stage",
            None,
            Some("pick"),
            "chk_run_step_stage",
            "a stage at 0",
        ),
        (
            -2,
            "stage",
            None,
            Some("nope"),
            "chk_run_step_stage",
            "a stage keyed nope",
        ),
        (
            -1,
            "stage",
            None,
            None,
            "chk_run_step_stage",
            "a stage at -1 with no key",
        ),
        (-1, "step", None, None, "chk_run_step_stage", "a step at -1"),
        (
            72,
            "part",
            None,
            Some("implement/x"),
            "chk_run_step_part",
            "a part with no parent",
        ),
        (
            73,
            "part",
            Some(planner),
            None,
            "chk_run_step_part",
            "a part with no key",
        ),
        (
            74,
            "swarm",
            None,
            None,
            "chk_run_step_role",
            "the role swarm",
        ),
    ] {
        assert_refused(
            insert_role_step(pool, run, position, role, parent, key).await,
            "23514",
            constraint,
            what,
        );
    }
    assert_refused(
        insert_role_step(
            pool,
            run,
            75,
            "part",
            Some(uuid::Uuid::now_v7()),
            Some("implement/y"),
        )
        .await,
        "23503",
        "fk_run_step_parent_step",
        "a part under an unknown parent",
    );
    let other_planner = insert_role_step(pool, ids::RUN_2.as_uuid(), 70, "planner", None, None)
        .await
        .expect("a planner of another run");
    assert_refused(
        insert_role_step(
            pool,
            run,
            76,
            "part",
            Some(other_planner),
            Some("implement/z"),
        )
        .await,
        "23503",
        "fk_run_step_parent_step",
        "a part under a planner of another run",
    );
    assert_refused(
        sqlx::query_scalar::<_, uuid::Uuid>(
            "INSERT INTO run_step (id, run_id, position, phase_name, role, parent_step_id, node_key) \
             SELECT x, $1, 77, 'implement', 'part', x, 'implement/self' \
             FROM (SELECT gen_random_uuid() AS x) AS fresh RETURNING id",
        )
        .bind(run)
        .fetch_one(pool)
        .await,
        "23514",
        "chk_run_step_parent_not_self",
        "a step that is its own parent",
    );
    let listed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM run_step WHERE run_id = $1 AND parent_step_id = id",
    )
    .bind(run)
    .fetch_one(pool)
    .await
    .expect("count self-parented steps");
    assert_eq!(listed, 0, "no step names itself as its parent");

    db.drop_db().await;
}

/// Inserts one `memory_entry` (`kind = 'fact'`) with `source` and `run_id`, and answers its id, or
/// the statement's error for the 0033 refusal tests (MOD-164 plan D1).
async fn insert_sourced_memory_entry(
    pool: &sqlx::PgPool,
    subject: &str,
    source: &str,
    run: Option<uuid::Uuid>,
) -> Result<uuid::Uuid, sqlx::Error> {
    use htui_core::fixtures::ids;
    sqlx::query_scalar(
        "INSERT INTO memory_entry (id, project_id, kind, subject, body, created_by, source, run_id) \
         VALUES (gen_random_uuid(), $1, 'fact', $2, 'body', $3, $4, $5) RETURNING id",
    )
    .bind(ids::PROJECT_HTUI.as_uuid())
    .bind(subject)
    .bind(ids::USER.as_uuid())
    .bind(source)
    .bind(run)
    .fetch_one(pool)
    .await
}

/// MOD-164 plan D1: `0033_memory_capture.sql`'s rules. A person's entry naming a run is refused by
/// `chk_memory_entry_person_has_no_run`, a source outside person and run by the source CHECK; a
/// run's entry with its run, and a person's with none, are admitted, and a person's reads back with
/// zeroed counters. The recreated `trg_memory_entry_updated_at` moves `updated_at` on an UPDATE that
/// moves the counters and `body` together, and on a no-op `SET body = body` (review L6: only a
/// counters-only UPDATE leaves it). `chk_run_step_stage` now takes -4: `capture` there is admitted,
/// and so is `pick` (nothing binds a key to its position), while -5 is refused. `run_id` and
/// `item_id` each have a partial index behind their `ON DELETE SET NULL` (review L5).
#[cfg(feature = "demo")]
#[tokio::test]
async fn the_0031_checks_refuse_what_they_name() {
    use htui_core::fixtures::ids;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let pool = &db.pool;
    let run = ids::RUN_1.as_uuid();

    let person = insert_sourced_memory_entry(pool, "mod164 person", "person", None)
        .await
        .expect("a person's entry with no run is admitted");
    let counters: (String, i32, i32, i32) = sqlx::query_as(
        "SELECT source, shown_steps, shown_done, shown_failed FROM memory_entry WHERE id = $1",
    )
    .bind(person)
    .fetch_one(pool)
    .await
    .expect("read the person's entry back");
    assert_eq!(
        counters,
        ("person".to_owned(), 0, 0, 0),
        "a person's entry defaults its counters to zero"
    );
    insert_sourced_memory_entry(pool, "mod164 run", "run", Some(run))
        .await
        .expect("a run's entry naming its run is admitted");
    assert_refused(
        insert_sourced_memory_entry(pool, "mod164 person with run", "person", Some(run)).await,
        "23514",
        "chk_memory_entry_person_has_no_run",
        "a person's entry naming a run",
    );
    assert_refused(
        insert_sourced_memory_entry(pool, "mod164 robot", "robot", None).await,
        "23514",
        "chk_memory_entry_source",
        "the source robot",
    );
    assert_refused(
        sqlx::query("UPDATE memory_entry SET shown_done = -1 WHERE id = $1")
            .bind(person)
            .execute(pool)
            .await,
        "23514",
        "chk_memory_entry_shown_done",
        "a negative shown_done",
    );

    let updated_at = |id: uuid::Uuid| async move {
        sqlx::query_scalar::<_, chrono::DateTime<chrono::Utc>>(
            "SELECT updated_at FROM memory_entry WHERE id = $1",
        )
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("read updated_at")
    };
    for (statement, what) in [
        (
            "UPDATE memory_entry SET shown_steps = shown_steps + 1, body = 'body, amended' \
             WHERE id = $1",
            "an UPDATE moving the counters and the body",
        ),
        (
            "UPDATE memory_entry SET body = body WHERE id = $1",
            "a no-op UPDATE of the body",
        ),
    ] {
        let before = updated_at(person).await;
        sqlx::query(statement)
            .bind(person)
            .execute(pool)
            .await
            .unwrap_or_else(|err| panic!("{what}: {err}"));
        assert!(updated_at(person).await > before, "{what} moves updated_at");
    }

    for (name, definition) in [
        (
            "idx_memory_entry_run",
            "CREATE INDEX idx_memory_entry_run ON public.memory_entry USING btree (run_id) \
             WHERE (run_id IS NOT NULL)",
        ),
        (
            "idx_memory_entry_item",
            "CREATE INDEX idx_memory_entry_item ON public.memory_entry USING btree (item_id) \
             WHERE (item_id IS NOT NULL)",
        ),
    ] {
        let actual: Option<String> = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' AND indexname = $1",
        )
        .bind(name)
        .fetch_optional(pool)
        .await
        .unwrap_or_else(|err| panic!("read `{name}`'s definition: {err}"));
        assert_eq!(actual.as_deref(), Some(definition), "0033's `{name}`");
    }

    insert_role_step(pool, run, -4, "stage", None, Some("capture"))
        .await
        .expect("the capture stage at -4 is admitted");
    insert_role_step(pool, ids::RUN_2.as_uuid(), -4, "stage", None, Some("pick"))
        .await
        .expect("pick at -4 is admitted: nothing binds a key to its position");
    assert_refused(
        insert_role_step(pool, run, -6, "stage", None, Some("capture")).await,
        "23514",
        "chk_run_step_stage",
        "a capture stage at -6",
    );

    db.drop_db().await;
}

/// MOD-139 plan D1 (blueprint §T1.2 rows 9-11, 13-14): `run_plan`'s rules. A plan inserted with
/// no status reads `proposed` with NULL `base_refs`; a repeated revision, a negative revision or
/// base position, an unknown scope or status and an admission without refs are each refused by
/// their own name, and so is a planner step of another run (MOD-139 M1 F1: the planner foreign
/// key is `(run_id, planner_step_id)`). Admitting moves `updated_at` (`trg_run_plan_updated_at`),
/// deleting the planner step takes its plans and its part rows, and the four new indexes exist
/// (MOD-139 M1 F1's unique (run_id, id) is one).
#[cfg(feature = "demo")]
#[tokio::test]
async fn the_0029_run_plan_checks_refuse_what_they_name() {
    use htui_core::fixtures::ids;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let pool = &db.pool;
    let run = ids::RUN_1.as_uuid();
    let planner = insert_role_step(pool, run, 80, "planner", None, None)
        .await
        .expect("a planner step");
    let part = insert_role_step(pool, run, 82, "part", Some(planner), Some("implement/api"))
        .await
        .expect("a part under the planner");
    let plan = |revision: i32, scope: &'static str, base_position: i32| {
        sqlx::query_scalar::<_, uuid::Uuid>(
            "INSERT INTO run_plan (id, run_id, revision, planner_step_id, scope, base_position, \
                                   body, digest) \
             VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, '{}'::jsonb, 'sha256:x') RETURNING id",
        )
        .bind(run)
        .bind(revision)
        .bind(planner)
        .bind(scope)
        .bind(base_position)
        .fetch_one(pool)
    };

    let id = plan(0, "parts", 81).await.expect("a plan is admitted");
    let (status, refs, created, updated): (
        String,
        Option<serde_json::Value>,
        chrono::DateTime<chrono::Utc>,
        chrono::DateTime<chrono::Utc>,
    ) = sqlx::query_as(
        "SELECT status, base_refs, created_at, updated_at FROM run_plan WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .expect("read the plan back");
    assert_eq!(
        (status.as_str(), refs),
        ("proposed", None),
        "an inserted plan is proposed with no refs"
    );

    assert_refused(
        plan(0, "graph", 81).await,
        "23505",
        "uq_run_plan_revision",
        "a repeated revision",
    );
    let other_planner = insert_role_step(pool, ids::RUN_2.as_uuid(), 80, "planner", None, None)
        .await
        .expect("a planner step of another run");
    assert_refused(
        sqlx::query_scalar::<_, uuid::Uuid>(
            "INSERT INTO run_plan (id, run_id, revision, planner_step_id, scope, base_position, \
                                   body, digest) \
             VALUES (gen_random_uuid(), $1, 1, $2, 'parts', 81, '{}'::jsonb, 'sha256:x') \
             RETURNING id",
        )
        .bind(run)
        .bind(other_planner)
        .fetch_one(pool)
        .await,
        "23503",
        "fk_run_plan_planner_step",
        "a planner step of another run",
    );
    assert_refused(
        plan(-1, "parts", 81).await,
        "23514",
        "chk_run_plan_revision",
        "revision -1",
    );
    assert_refused(
        plan(1, "parts", -1).await,
        "23514",
        "chk_run_plan_base_position",
        "base position -1",
    );
    assert_refused(
        plan(1, "nodes", 81).await,
        "23514",
        "chk_run_plan_scope",
        "the scope nodes",
    );
    assert_refused(
        sqlx::query("UPDATE run_plan SET status = 'done' WHERE id = $1")
            .bind(id)
            .execute(pool)
            .await,
        "23514",
        "chk_run_plan_status",
        "the status done",
    );
    assert_refused(
        sqlx::query("UPDATE run_plan SET status = 'admitted' WHERE id = $1")
            .bind(id)
            .execute(pool)
            .await,
        "23514",
        "chk_run_plan_admitted_base_refs",
        "an admission without refs",
    );

    sqlx::query("UPDATE run_plan SET status = 'admitted', base_refs = $2 WHERE id = $1")
        .bind(id)
        .bind(json!({"r": "abc"}))
        .execute(pool)
        .await
        .expect("an admission with refs lands");
    let moved: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM run_plan WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .expect("read updated_at");
    assert_eq!(created, updated, "inserted with created_at == updated_at");
    assert!(
        moved > updated,
        "the status move moves updated_at through the trigger"
    );

    sqlx::query("DELETE FROM run_step WHERE id = $1")
        .bind(planner)
        .execute(pool)
        .await
        .expect("delete the planner step");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM run_plan WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
        .expect("count the run's plans");
    assert_eq!(left, 0, "deleting the planner step takes its plans");
    let parts: i64 = sqlx::query_scalar("SELECT count(*) FROM run_step WHERE id = $1")
        .bind(part)
        .fetch_one(pool)
        .await
        .expect("count the part");
    assert_eq!(parts, 0, "deleting the planner step takes its part rows");

    let indexes: BTreeSet<String> = sqlx::query_scalar(
        "SELECT indexname::text FROM pg_indexes WHERE schemaname = 'public' \
         AND indexname IN ('idx_run_step_parent_step', 'idx_run_plan_updated_at', \
                           'idx_run_plan_planner_step', 'uq_run_step_run_id')",
    )
    .fetch_all(pool)
    .await
    .expect("read pg_indexes")
    .into_iter()
    .collect();
    assert_eq!(
        indexes,
        BTreeSet::from(
            [
                "idx_run_plan_planner_step",
                "idx_run_plan_updated_at",
                "idx_run_step_parent_step",
                "uq_run_step_run_id"
            ]
            .map(str::to_owned)
        ),
        "0029 creates its four indexes, the composite keys' unique (run_id, id) among them"
    );

    db.drop_db().await;
}

/// MOD-139 plan D1: 0029 backfills nothing. A `run_step` written before it reads `role = 'step'`
/// with no parent and no key, and `role` is `NOT NULL DEFAULT 'step'`. Staged at v28, as on a real
/// box.
#[tokio::test]
async fn migration_0029_defaults_existing_steps_to_step() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(28, &db.pool)
        .await
        .expect("apply 0001 through 0028");
    let pool = &db.pool;
    let user = insert_user(pool, "mod139").await;
    let project = insert_project(pool, user, "divided").await;
    let box_id = insert_box(pool, user).await;
    let run = insert_run(pool, project, "chat", "done", box_id, user).await;
    let mut steps = Vec::new();
    for position in [0, 1] {
        let id: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO run_step (run_id, position, phase_name, status) \
             VALUES ($1, $2, 'chat', 'done') RETURNING id",
        )
        .bind(run)
        .bind(position)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|err| panic!("insert a v28 step at {position}: {err}"));
        steps.push(id);
    }

    MIGRATOR.run(pool).await.expect("apply 0029");

    for id in steps {
        let row: (String, Option<uuid::Uuid>, Option<String>) =
            sqlx::query_as("SELECT role, parent_step_id, node_key FROM run_step WHERE id = $1")
                .bind(id)
                .fetch_one(pool)
                .await
                .expect("read the migrated step");
        assert_eq!(
            row,
            ("step".to_owned(), None, None),
            "a step from before 0029 is an ordinary step with no parent and no key"
        );
    }
    let (nullable, default): (String, Option<String>) = sqlx::query_as(
        "SELECT is_nullable::text, column_default::text FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = 'run_step' AND column_name = 'role'",
    )
    .fetch_one(pool)
    .await
    .expect("read run_step.role's column");
    assert_eq!(
        (nullable.as_str(), default.as_deref()),
        ("NO", Some("'step'::text")),
        "run_step.role is NOT NULL DEFAULT 'step'"
    );
    for column in ["parent_step_id", "node_key"] {
        assert_eq!(
            column_nullable(pool, "run_step", column).await.as_deref(),
            Some("YES"),
            "run_step.{column} is nullable"
        );
    }

    db.drop_db().await;
}
