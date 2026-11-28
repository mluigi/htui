//! The `component_catalogue` topic of `migrations`.

use super::*;

/// MOD-117 M1 (plan D4): `0054_component_catalogue.sql` over a v53 schema. A bundled kind with
/// its `base` and a person's kind without one are admitted, and `edited` reads `spec <> base`;
/// a bad `component_type`, a `user` row with a `base`, a `bundled` row without one, a spec that
/// is not an object and a `spec_format` of 0 are each refused by the rule that names them, as is
/// a second catalogue row.
#[tokio::test]
async fn migration_0054_creates_the_component_catalogue() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(53, &db.pool)
        .await
        .expect("apply 0001 through 0053");
    let pool = &db.pool;
    MIGRATOR.run_to(54, pool).await.expect("apply 0054");

    let insert = async |slug: &str,
                        component_type: &str,
                        origin: &str,
                        spec: serde_json::Value,
                        spec_format: i16,
                        base: Option<serde_json::Value>| {
        sqlx::query(
            "INSERT INTO component_kind (id, slug, component_type, origin, spec, spec_format, base) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(slug)
        .bind(component_type)
        .bind(origin)
        .bind(spec)
        .bind(spec_format)
        .bind(base)
        .execute(pool)
        .await
    };
    let spec = json!({ "name": "PostgreSQL" });
    let edited_spec = json!({ "name": "Postgres, edited" });

    insert(
        "postgres",
        "database",
        "bundled",
        spec.clone(),
        1,
        Some(spec.clone()),
    )
    .await
    .expect("a bundled kind with its base is admitted");
    insert(
        "redis",
        "cache",
        "bundled",
        edited_spec.clone(),
        1,
        Some(spec.clone()),
    )
    .await
    .expect("an edited bundled kind is admitted");
    insert("mine", "custom_image", "user", spec.clone(), 1, None)
        .await
        .expect("a person's kind without a base is admitted");
    let edited: Vec<(String, bool)> =
        sqlx::query_as("SELECT slug, edited FROM component_kind ORDER BY slug")
            .fetch_all(pool)
            .await
            .expect("read edited");
    assert_eq!(
        edited,
        [
            ("mine".to_owned(), false),
            ("postgres".to_owned(), false),
            ("redis".to_owned(), true),
        ],
        "edited reads spec <> base, and false without a base"
    );

    for (slug, component_type, origin, spec, spec_format, base, constraint, what) in [
        (
            "a",
            "spreadsheet",
            "user",
            spec.clone(),
            1,
            None,
            "chk_component_kind_type",
            "an unknown component_type",
        ),
        (
            "b",
            "database",
            "user",
            spec.clone(),
            1,
            Some(spec.clone()),
            "chk_component_kind_base",
            "a user row with a base",
        ),
        (
            "c",
            "database",
            "bundled",
            spec.clone(),
            1,
            None,
            "chk_component_kind_base",
            "a bundled row without a base",
        ),
        (
            "d",
            "database",
            "user",
            json!(["not", "an", "object"]),
            1,
            None,
            "chk_component_kind_spec",
            "a spec that is not an object",
        ),
        (
            "e",
            "database",
            "user",
            spec.clone(),
            0,
            None,
            "chk_component_kind_format",
            "spec_format 0",
        ),
        (
            "Not-A-Slug",
            "database",
            "user",
            spec.clone(),
            1,
            None,
            "chk_component_kind_slug",
            "a slug outside the pattern",
        ),
        (
            "bad-origin",
            "database",
            "imported",
            spec.clone(),
            1,
            None,
            "chk_component_kind_origin",
            "an unknown origin",
        ),
    ] {
        let err = insert(slug, component_type, origin, spec, spec_format, base)
            .await
            .expect_err(what);
        let code = err
            .as_database_error()
            .and_then(|e| e.code())
            .map(|code| code.into_owned());
        assert_eq!(
            code.as_deref(),
            Some("23514"),
            "{what} is a CHECK violation"
        );
        assert_refused_by(err, constraint, what);
    }
    let err = insert("postgres", "database", "user", spec.clone(), 1, None)
        .await
        .expect_err("a taken slug");
    let code = err
        .as_database_error()
        .and_then(|e| e.code())
        .map(|code| code.into_owned());
    assert_eq!(
        code.as_deref(),
        Some("23505"),
        "a taken slug is a unique violation"
    );

    let state = async |singleton: bool, revision: i32, source: &str| {
        sqlx::query(
            "INSERT INTO component_catalogue (singleton, revision, source, updated_at) \
             VALUES ($1, $2, $3, now())",
        )
        .bind(singleton)
        .bind(revision)
        .bind(source)
        .execute(pool)
        .await
    };
    state(true, 1, "bundled")
        .await
        .expect("the one catalogue row is admitted");
    let url: Option<String> = sqlx::query_scalar("SELECT url FROM component_catalogue")
        .fetch_one(pool)
        .await
        .expect("read the url");
    assert_eq!(url, None, "the URL starts unset");
    for (singleton, revision, source, code, what) in [
        (true, 2, "published", "23505", "a second catalogue row"),
        (
            false,
            2,
            "published",
            "23514",
            "a row that is not the singleton",
        ),
        (true, -1, "bundled", "23514", "a negative revision"),
        (true, 1, "mirror", "23514", "an unknown source"),
    ] {
        let err = state(singleton, revision, source).await.expect_err(what);
        let got = err
            .as_database_error()
            .and_then(|e| e.code())
            .map(|code| code.into_owned());
        assert_eq!(got.as_deref(), Some(code), "{what} is refused with {code}");
    }

    db.drop_db().await;
}

/// MOD-117 M2 (plan D4): `0055_workspace_components.sql` over a v54 schema. A workspace's
/// component, a project-only one and an own and a none use are admitted; each rule refuses the
/// row that breaks it (`23514` for a CHECK, `23503` for a foreign key); a kind in use cannot be
/// deleted (`23001`, `ON DELETE RESTRICT` on Postgres 18); an unlink, a project delete and a
/// workspace delete drop the rows they strand.
#[tokio::test]
#[expect(clippy::too_many_lines, reason = "one row per rule")]
async fn migration_0055_creates_workspace_components() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(54, &db.pool)
        .await
        .expect("apply 0001 through 0054");
    let pool = &db.pool;
    MIGRATOR.run_to(55, pool).await.expect("apply 0055");

    let user = insert_user(pool, "mod117").await;
    let platform = insert_workspace(pool, user, "platform").await;
    let graphics = insert_workspace(pool, user, "graphics").await;
    let htui = insert_project(pool, user, "htui").await;
    let agy = insert_project(pool, user, "agy").await;
    let vulkan = insert_project(pool, user, "vulkan").await;
    link_project(pool, platform, htui).await;
    link_project(pool, platform, agy).await;
    link_project(pool, graphics, vulkan).await;
    let kind = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO component_kind (id, slug, component_type, origin, spec, spec_format) \
         VALUES ($1, 'mine', 'database', 'user', '{\"name\": \"Mine\"}', 1)",
    )
    .bind(kind)
    .execute(pool)
    .await
    .expect("insert a kind");

    let code_of = |err: &sqlx::Error| {
        err.as_database_error()
            .and_then(|e| e.code())
            .map(|code| code.into_owned())
    };
    let component = async |workspace: uuid::Uuid,
                           project: Option<uuid::Uuid>,
                           name: &str,
                           containers: Vec<&str>,
                           ports: serde_json::Value| {
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO component \
                 (id, workspace_id, project_id, name, kind_id, spec, spec_format, version, \
                  containers, ports) \
             VALUES ($1, $2, $3, $4, $5, '{\"name\": \"Mine\"}', 1, '18', $6, $7)",
        )
        .bind(id)
        .bind(workspace)
        .bind(project)
        .bind(name)
        .bind(kind)
        .bind(containers)
        .bind(ports)
        .execute(pool)
        .await
        .map(|_| id)
    };
    let ports = json!([{ "container": "main", "port": "db", "host": 5432 }]);
    let db_row = component(platform, None, "db", vec!["main"], ports.clone())
        .await
        .expect("a workspace's component is admitted");
    component(platform, Some(agy), "only", vec!["main"], ports.clone())
        .await
        .expect("a member project's own component is admitted");
    let bus = component(graphics, None, "bus", vec!["main"], ports.clone())
        .await
        .expect("another workspace's component is admitted");

    let use_row = async |component: uuid::Uuid,
                         workspace: uuid::Uuid,
                         project: uuid::Uuid,
                         mode: &str,
                         ports: Option<serde_json::Value>,
                         instance: Option<&str>| {
        sqlx::query(
            "INSERT INTO component_use \
                 (component_id, workspace_id, project_id, mode, ports, instance) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(component)
        .bind(workspace)
        .bind(project)
        .bind(mode)
        .bind(ports)
        .bind(instance)
        .execute(pool)
        .await
    };
    use_row(
        db_row,
        platform,
        agy,
        "own",
        Some(ports.clone()),
        Some("agy"),
    )
    .await
    .expect("an own use is admitted");
    use_row(db_row, platform, htui, "none", None, None)
        .await
        .expect("a none use is admitted");

    for (name, containers, ports, constraint, what) in [
        (
            "Db",
            vec!["main"],
            ports.clone(),
            "chk_component_name",
            "a name outside the pattern",
        ),
        (
            "empty",
            Vec::new(),
            ports.clone(),
            "chk_component_containers",
            "no container",
        ),
        (
            "object",
            vec!["main"],
            json!({ "host": 5432 }),
            "chk_component_ports",
            "ports that are not an array",
        ),
    ] {
        let err = component(platform, None, name, containers, ports)
            .await
            .expect_err(what);
        assert_eq!(code_of(&err).as_deref(), Some("23514"), "{what}");
        assert_refused_by(err, constraint, what);
    }
    let err = component(platform, Some(vulkan), "stray", vec!["main"], ports.clone())
        .await
        .expect_err("a project outside the workspace");
    assert_eq!(code_of(&err).as_deref(), Some("23503"));
    assert_refused_by(err, "fk_component_member", "a non-member project");
    let err = component(platform, None, "db", vec!["main"], ports.clone())
        .await
        .expect_err("a taken name");
    assert_eq!(code_of(&err).as_deref(), Some("23505"), "a taken name");
    for (bad_version, what) in [
        ("-18", "a version starting with a dash"),
        ("", "no version"),
    ] {
        let err = sqlx::query(
            "INSERT INTO component \
                 (id, workspace_id, name, kind_id, spec, spec_format, version, containers, ports) \
             VALUES ($1, $2, 'v', $3, '{}', 1, $4, '{main}', '[]')",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(platform)
        .bind(kind)
        .bind(bad_version)
        .execute(pool)
        .await
        .expect_err(what);
        assert_eq!(code_of(&err).as_deref(), Some("23514"), "{what}");
        assert_refused_by(err, "chk_component_version", what);
    }
    for (spec, format, constraint, what) in [
        (
            json!(["no"]),
            1_i16,
            "chk_component_spec",
            "a spec that is not an object",
        ),
        (json!({}), 0, "chk_component_format", "spec_format 0"),
    ] {
        let err = sqlx::query(
            "INSERT INTO component \
                 (id, workspace_id, name, kind_id, spec, spec_format, version, containers, ports) \
             VALUES ($1, $2, 's', $3, $4, $5, '18', '{main}', '[]')",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(platform)
        .bind(kind)
        .bind(spec)
        .bind(format)
        .execute(pool)
        .await
        .expect_err(what);
        assert_eq!(code_of(&err).as_deref(), Some("23514"), "{what}");
        assert_refused_by(err, constraint, what);
    }

    for (mode, ports, instance, constraint, what) in [
        (
            "own",
            None,
            Some("htui"),
            "chk_component_use_ports",
            "own without ports",
        ),
        (
            "none",
            Some(ports.clone()),
            None,
            "chk_component_use_ports",
            "none with ports",
        ),
        (
            "own",
            Some(ports.clone()),
            None,
            "chk_component_use_instance",
            "own without an instance",
        ),
        (
            "none",
            None,
            Some("htui"),
            "chk_component_use_instance",
            "none with an instance",
        ),
        (
            "own",
            Some(ports.clone()),
            Some("Htui"),
            "chk_component_use_instance_word",
            "an instance outside the pattern",
        ),
        (
            "own",
            Some(ports.clone()),
            Some("abcdefghijklmnopq"),
            "chk_component_use_instance_word",
            "an instance of 17 characters",
        ),
        (
            "shared",
            None,
            None,
            "chk_component_use_mode",
            "an unknown mode",
        ),
    ] {
        sqlx::query("DELETE FROM component_use WHERE component_id = $1 AND project_id = $2")
            .bind(db_row)
            .bind(htui)
            .execute(pool)
            .await
            .expect("clear htui's use");
        let err = use_row(db_row, platform, htui, mode, ports, instance)
            .await
            .expect_err(what);
        assert_eq!(code_of(&err).as_deref(), Some("23514"), "{what}");
        assert_refused_by(err, constraint, what);
    }
    let err = use_row(bus, platform, htui, "none", None, None)
        .await
        .expect_err("a use whose workspace differs from its component's");
    assert_eq!(code_of(&err).as_deref(), Some("23503"));
    assert_refused_by(
        err,
        "fk_component_use_component",
        "a use whose workspace differs from its component's",
    );
    let err = use_row(db_row, platform, vulkan, "none", None, None)
        .await
        .expect_err("a use by a non-member project");
    assert_eq!(code_of(&err).as_deref(), Some("23503"));
    assert_refused_by(err, "fk_component_use_member", "a non-member project's use");
    use_row(db_row, platform, htui, "none", None, None)
        .await
        .expect("htui's use again");

    let err = sqlx::query("DELETE FROM component_kind WHERE id = $1")
        .bind(kind)
        .execute(pool)
        .await
        .expect_err("a kind in use");
    assert_eq!(
        code_of(&err).as_deref(),
        Some("23001"),
        "ON DELETE RESTRICT on Postgres 18"
    );

    sqlx::query("DELETE FROM workspace_project WHERE workspace_id = $1 AND project_id = $2")
        .bind(platform)
        .bind(agy)
        .execute(pool)
        .await
        .expect("unlink agy");
    let left: Vec<String> = sqlx::query_scalar("SELECT name FROM component ORDER BY name")
        .fetch_all(pool)
        .await
        .expect("read the names");
    assert_eq!(
        left,
        ["bus", "db"],
        "the unlink dropped agy's own component"
    );
    let users: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT project_id FROM component_use")
        .fetch_all(pool)
        .await
        .expect("read the uses");
    assert_eq!(users, [htui], "the unlink dropped agy's use, htui's stays");

    sqlx::query("DELETE FROM project WHERE id = $1")
        .bind(htui)
        .execute(pool)
        .await
        .expect("delete htui");
    assert_eq!(
        common::count(pool, "component_use").await,
        0,
        "a project delete drops its uses"
    );
    sqlx::query("DELETE FROM workspace WHERE id = $1")
        .bind(platform)
        .execute(pool)
        .await
        .expect("delete platform");
    let left: Vec<String> = sqlx::query_scalar("SELECT name FROM component ORDER BY name")
        .fetch_all(pool)
        .await
        .expect("read the names");
    assert_eq!(left, ["bus"], "a workspace delete drops its components");
    sqlx::query("DELETE FROM component WHERE id = $1")
        .bind(bus)
        .execute(pool)
        .await
        .expect("remove the last component");
    sqlx::query("DELETE FROM component_kind WHERE id = $1")
        .bind(kind)
        .execute(pool)
        .await
        .expect("a kind no component holds is deleted");

    db.drop_db().await;
}

/// MOD-128 M1 (plan D13): `0056_bundle.sql` over a v55 schema. The three tables and their
/// columns; an entry, a linked part and entry and part switches are admitted; each named
/// constraint refuses the row that breaks it; `NULLS NOT DISTINCT` refuses a second entry switch
/// of a project; an owned row cannot be deleted (`23001`, `ON DELETE RESTRICT` on Postgres 18);
/// a project delete drops its switches.
#[tokio::test]
#[expect(clippy::too_many_lines, reason = "one row per rule")]
async fn migration_0056_creates_the_bundle_tables() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(55, &db.pool)
        .await
        .expect("apply 0001 through 0055");
    let pool = &db.pool;
    MIGRATOR.run_to(56, pool).await.expect("apply 0056");

    for (table, expected) in [
        (
            "bundle_entry",
            vec!["key", "revision", "created_at", "updated_at"],
        ),
        ("bundle_part", vec!["entry", "part", "mcp_server_id"]),
        (
            "bundle_switch",
            vec!["project_id", "entry", "part", "enabled", "updated_at"],
        ),
    ] {
        let columns: Vec<String> = sqlx::query_scalar(
            "SELECT column_name::text FROM information_schema.columns \
             WHERE table_schema = 'public' AND table_name = $1 ORDER BY ordinal_position",
        )
        .bind(table)
        .fetch_all(pool)
        .await
        .expect("read the columns");
        assert_eq!(columns, expected, "{table}'s columns");
    }

    let user = insert_user(pool, "mod128").await;
    let htui = insert_project(pool, user, "htui").await;
    let agy = insert_project(pool, user, "agy").await;
    let server = async |name: &str| {
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO mcp_server (id, name, transport, command, created_by) \
             VALUES ($1, $2, 'stdio', 'reader', $3)",
        )
        .bind(id)
        .bind(name)
        .bind(user)
        .execute(pool)
        .await
        .expect("insert an mcp_server");
        id
    };
    let owned = server("reader-mcp").await;
    let spare = server("spare-mcp").await;

    let entry = async |key: &str, revision: i32| {
        sqlx::query("INSERT INTO bundle_entry (key, revision) VALUES ($1, $2)")
            .bind(key)
            .bind(revision)
            .execute(pool)
            .await
    };
    let part = async |entry: &str, part: &str, server: uuid::Uuid| {
        sqlx::query("INSERT INTO bundle_part (entry, part, mcp_server_id) VALUES ($1, $2, $3)")
            .bind(entry)
            .bind(part)
            .bind(server)
            .execute(pool)
            .await
    };
    let switch = async |project: uuid::Uuid, entry: &str, part: Option<&str>, enabled: bool| {
        sqlx::query(
            "INSERT INTO bundle_switch (project_id, entry, part, enabled) VALUES ($1, $2, $3, $4)",
        )
        .bind(project)
        .bind(entry)
        .bind(part)
        .bind(enabled)
        .execute(pool)
        .await
    };

    entry("reader", 1).await.expect("an entry is admitted");
    entry("other", 0).await.expect("revision 0 is admitted");
    for (key, revision, constraint, what) in [
        ("Reader", 1, "chk_bundle_entry_key", "an upper-case key"),
        (
            "1reader",
            1,
            "chk_bundle_entry_key",
            "a key starting with a digit",
        ),
        (
            "a-key-of-thirty-three-bytes-long1",
            1,
            "chk_bundle_entry_key",
            "a key of 33 bytes",
        ),
        (
            "negative",
            -1,
            "chk_bundle_entry_revision",
            "a negative revision",
        ),
    ] {
        let err = entry(key, revision)
            .await
            .expect_err("the row breaks a rule");
        assert_refused_by(err, constraint, what);
    }

    part("reader", "mcp", owned)
        .await
        .expect("a linked part is admitted");
    let err = part("reader", "Mcp", spare)
        .await
        .expect_err("an upper-case part key");
    assert_refused_by(err, "chk_bundle_part_key", "an upper-case part key");
    let err = part("other", "mcp", owned)
        .await
        .expect_err("a row with two owners");
    assert_refused_by(err, "uq_bundle_part_server", "a second owner of one row");
    let err = part("other", "mcp", uuid::Uuid::now_v7())
        .await
        .expect_err("an unknown row");
    assert_refused_by(err, "fk_bundle_part_server", "a link to no row");

    switch(htui, "reader", None, false)
        .await
        .expect("an entry switch is admitted");
    switch(htui, "reader", Some("mcp"), false)
        .await
        .expect("a switch of a linked part is admitted");
    switch(agy, "reader", None, true)
        .await
        .expect("another project's entry switch is admitted");
    let err = switch(htui, "reader", None, true)
        .await
        .expect_err("a second entry switch");
    assert_refused_by(
        err,
        "uq_bundle_switch",
        "a second entry switch of one project (NULLS NOT DISTINCT)",
    );
    let err = switch(htui, "reader", Some("daemon"), true)
        .await
        .expect_err("an unlinked part");
    assert_refused_by(err, "fk_bundle_switch_part", "a switch of an unlinked part");

    let code_of = |err: &sqlx::Error| {
        err.as_database_error()
            .and_then(|e| e.code())
            .map(|code| code.into_owned())
    };
    let err = sqlx::query("DELETE FROM mcp_server WHERE id = $1")
        .bind(owned)
        .execute(pool)
        .await
        .expect_err("an owned row is held");
    assert_eq!(
        code_of(&err).as_deref(),
        Some("23001"),
        "ON DELETE RESTRICT on Postgres 18"
    );
    assert_refused_by(err, "fk_bundle_part_server", "deleting an owned row");

    sqlx::query("DELETE FROM project WHERE id = $1")
        .bind(htui)
        .execute(pool)
        .await
        .expect("delete htui");
    let left: Vec<(uuid::Uuid, Option<String>)> =
        sqlx::query_as("SELECT project_id, part FROM bundle_switch")
            .fetch_all(pool)
            .await
            .expect("read the switches");
    assert_eq!(left, [(agy, None)], "a project delete drops its switches");

    sqlx::query("DELETE FROM bundle_entry WHERE key = 'reader'")
        .execute(pool)
        .await
        .expect("an entry delete cascades its parts and switches");
    assert_eq!(common::count(pool, "bundle_part").await, 0, "its parts go");
    assert_eq!(
        common::count(pool, "bundle_switch").await,
        0,
        "its switches go"
    );
    sqlx::query("DELETE FROM mcp_server WHERE id = $1")
        .bind(owned)
        .execute(pool)
        .await
        .expect("an unlinked row deletes");

    db.drop_db().await;
}

/// MOD-154 D1: `0059_status_requests.sql` over a v58 schema holding an item, run, step, and
/// item_draft. Verifies CHECK constraints, nullable `step_id`, `item_draft_number_seq` untouched,
/// indexes, cascades (`step_id`, `run_id`, `item_id`), and `COMMENT ON` metadata.
#[tokio::test]
async fn migration_0059_creates_status_request() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(58, &db.pool)
        .await
        .expect("apply 0001 through 0058");
    let pool = &db.pool;
    let user = insert_user(pool, "mod154").await;
    let pk = plant_project_kind(pool, user, "sr").await;
    let box_id = insert_box(pool, user).await;
    let item = plant_item(pool, pk, 1, "open", None, user).await;
    let run = insert_item_run(
        pool,
        pk.0,
        item,
        "graph",
        "running",
        "2026-11-25T00:00:00Z",
        box_id,
        user,
    )
    .await
    .expect("plant a v58 item run");
    let step = insert_role_step(pool, run, 0, "step", None, None)
        .await
        .expect("plant a v58 step");
    let (_, draft_before) = insert_draft(pool, pk, (run, step), "before", "why")
        .await
        .expect("plant an item_draft");

    MIGRATOR.run_to(59, pool).await.expect("apply 0059");

    let insert_sr = async |step_id: Option<uuid::Uuid>,
                           requested_status: &'static str,
                           resolution: Option<&'static str>,
                           reason: String|
           -> Result<uuid::Uuid, sqlx::Error> {
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO status_request (id, item_id, run_id, step_id, requested_status, resolution, reason) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(id)
        .bind(item)
        .bind(run)
        .bind(step_id)
        .bind(requested_status)
        .bind(resolution)
        .bind(reason)
        .execute(pool)
        .await?;
        Ok(id)
    };

    // Valid inserts: step_id nullable, open/blocked without resolution, closed with/without resolution.
    let sr_null_step = insert_sr(None, "open", None, "reopen".to_owned())
        .await
        .expect("nullable step_id admitted");
    let sr_blocked = insert_sr(Some(step), "blocked", None, "waiting".to_owned())
        .await
        .expect("blocked admitted");
    let sr_closed = insert_sr(Some(step), "closed", Some("done"), "x".repeat(2048))
        .await
        .expect("closed with resolution and 2048B reason admitted");
    let _sr_closed_none = insert_sr(Some(step), "closed", None, "close any".to_owned())
        .await
        .expect("closed without resolution admitted");

    // item_draft_number_seq is NOT consumed by status_request.
    let (_, draft_after) = insert_draft(pool, pk, (run, step), "after", "why")
        .await
        .expect("plant second item_draft");
    assert_eq!(
        draft_after,
        draft_before + 1,
        "status_request must not consume item_draft_number_seq"
    );

    // CHECK constraints on INSERT.
    for (req_status, res, reason, constraint, what) in [
        (
            "invalid",
            None,
            "why".to_owned(),
            "chk_status_request_requested_status",
            "unknown requested_status",
        ),
        (
            "open",
            Some("done"),
            "why".to_owned(),
            "chk_status_request_resolution",
            "resolution on open",
        ),
        (
            "blocked",
            Some("rejected"),
            "why".to_owned(),
            "chk_status_request_resolution",
            "resolution on blocked",
        ),
        (
            "closed",
            Some("bogus"),
            "why".to_owned(),
            "chk_status_request_resolution",
            "unknown resolution on closed",
        ),
        (
            "open",
            None,
            "   ".to_owned(),
            "chk_status_request_reason",
            "blank reason",
        ),
        (
            "open",
            None,
            "x".repeat(2049),
            "chk_status_request_reason",
            "reason over 2048 bytes",
        ),
    ] {
        let err = insert_sr(Some(step), req_status, res, reason)
            .await
            .expect_err(what);
        assert_refused_by(err, constraint, what);
    }

    // CHECK constraints on decision columns.
    for (sql, id, extra, constraint, what) in [
        (
            "UPDATE status_request SET status = 'maybe', decided_by = $2, \
             decided_at = clock_timestamp() WHERE id = $1",
            sr_blocked,
            Some(user),
            "chk_status_request_status",
            "unknown status",
        ),
        (
            "UPDATE status_request SET status = 'accepted' WHERE id = $1 AND $2::uuid IS NULL",
            sr_blocked,
            None,
            "chk_status_request_decided",
            "decided without decided_by/decided_at",
        ),
        (
            "UPDATE status_request SET decided_by = $2 WHERE id = $1",
            sr_blocked,
            Some(user),
            "chk_status_request_decided",
            "pending with decided_by",
        ),
        (
            "UPDATE status_request SET status = 'accepted', decided_by = $2, \
             decided_at = clock_timestamp(), decision_reason = 'why' WHERE id = $1",
            sr_blocked,
            Some(user),
            "chk_status_request_decision_reason",
            "accepted with decision_reason",
        ),
        (
            "UPDATE status_request SET status = 'rejected', decided_by = $2, \
             decided_at = clock_timestamp(), decision_reason = repeat('x', 1025) WHERE id = $1",
            sr_blocked,
            Some(user),
            "chk_status_request_decision_reason",
            "decision_reason over 1024 bytes",
        ),
    ] {
        let err = sqlx::query(sql)
            .bind(id)
            .bind(extra)
            .execute(pool)
            .await
            .expect_err(what);
        assert_refused_by(err, constraint, what);
    }

    // Valid rejection at 1024 bytes.
    sqlx::query(
        "UPDATE status_request SET status = 'rejected', decided_by = $2, \
         decided_at = clock_timestamp(), decision_reason = repeat('x', 1024) WHERE id = $1",
    )
    .bind(sr_closed)
    .bind(user)
    .execute(pool)
    .await
    .expect("rejection with 1024B decision_reason admitted");

    // Indexes exist.
    let indexes: BTreeSet<String> = sqlx::query_scalar::<_, String>(
        "SELECT indexname::text FROM pg_indexes WHERE schemaname = 'public' AND tablename = 'status_request'",
    )
    .fetch_all(pool)
    .await
    .expect("read pg_indexes")
    .into_iter()
    .collect();
    for idx in [
        "idx_status_request_item",
        "idx_status_request_item_pending",
        "idx_status_request_run",
        "idx_status_request_step",
    ] {
        assert!(indexes.contains(idx), "missing index {idx}: {indexes:?}");
    }

    // Comments: Not mirrored and every column commented.
    let on_table: Option<String> =
        sqlx::query_scalar("SELECT obj_description('status_request'::regclass, 'pg_class')")
            .fetch_one(pool)
            .await
            .expect("table comment");
    assert!(
        on_table
            .as_deref()
            .is_some_and(|text| text.ends_with("Not mirrored.")),
        "status_request table comment ends with Not mirrored., got {on_table:?}"
    );
    let uncommented: Vec<String> = sqlx::query_scalar(
        "SELECT a.attname::text FROM pg_attribute a \
          WHERE a.attrelid = 'status_request'::regclass AND a.attnum > 0 AND NOT a.attisdropped \
            AND coalesce(col_description(a.attrelid, a.attnum), '') NOT LIKE 'MOD-154 D1: %' \
          ORDER BY a.attnum",
    )
    .fetch_all(pool)
    .await
    .expect("column comments");
    assert!(
        uncommented.is_empty(),
        "every column of status_request has a comment starting `MOD-154 D1: `, missing: {uncommented:?}"
    );

    // Cascades: deleting step drops step's rows, leaving sr_null_step; deleting item drops sr_null_step.
    sqlx::query("DELETE FROM run_step WHERE id = $1")
        .bind(step)
        .execute(pool)
        .await
        .expect("delete step");
    let remaining: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM status_request ORDER BY created_at, id")
            .fetch_all(pool)
            .await
            .expect("remaining");
    assert_eq!(remaining, vec![sr_null_step]);

    sqlx::query("DELETE FROM item WHERE id = $1")
        .bind(item)
        .execute(pool)
        .await
        .expect("delete item");
    assert_eq!(common::count(pool, "status_request").await, 0);

    db.drop_db().await;
}
