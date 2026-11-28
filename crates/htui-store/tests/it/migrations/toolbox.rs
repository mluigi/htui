//! The `toolbox` topic of `migrations`.

use super::*;

/// MOD-130 M1 (D1, D2, D7, D12, D13; plan P1-P3): `0040_execution_targets.sql` over a populated
/// v39 schema. The old rows read as machines with every `target_id` NULL; the local row exists;
/// the CHECKs refuse a second local, a machine without an OS family, a container without a
/// parent, a machine with one, a non-object locator and a half or unknown `run` target pair; a
/// container without an OS family under a machine is accepted; the constraint texts are pinned;
/// and an update moves `target.updated_at`.
#[tokio::test]
async fn migration_0040_adds_targets_and_box_kinds() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(39, &db.pool)
        .await
        .expect("apply 0001 through 0039");
    let pool = &db.pool;
    let user = insert_user(pool, "mod130").await;
    let machine = insert_box(pool, user).await;
    let pk = plant_project_kind(pool, user, "targets").await;
    let graph = insert_graph(pool, pk.0, "feature").await;
    let item = plant_item(pool, pk, 1, "open", None, user).await;
    let run = insert_run(pool, pk.0, "chat", "queued", machine, user).await;

    MIGRATOR.run_to(40, pool).await.expect("apply 0040");

    let (kind, parent, os): (String, Option<uuid::Uuid>, Option<String>) =
        sqlx::query_as("SELECT kind, parent_box_id, os_family FROM box WHERE id = $1")
            .bind(machine)
            .fetch_one(pool)
            .await
            .expect("read the v39 box");
    assert_eq!(
        (kind.as_str(), parent, os.as_deref()),
        ("machine", None, Some("linux")),
        "a box registered before 0040 is a machine with no parent"
    );
    for (table, id) in [
        ("project", pk.0),
        ("step_graph", graph),
        ("item", item),
        ("run", run),
    ] {
        let target: Option<uuid::Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT target_id FROM {table} WHERE id = $1"
        )))
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|err| panic!("read {table}.target_id: {err}"));
        assert_eq!(
            target, None,
            "{table}.target_id is NULL (inherit) on an old row"
        );
    }
    let source: Option<String> = sqlx::query_scalar("SELECT target_source FROM run WHERE id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
        .expect("read run.target_source");
    assert_eq!(source, None, "an old run has no target source");

    let local: (
        uuid::Uuid,
        String,
        String,
        serde_json::Value,
        Option<uuid::Uuid>,
        bool,
    ) = sqlx::query_as(
        "SELECT id, name, kind, locator, box_id, retired_at IS NULL FROM target \
              WHERE kind = 'local'",
    )
    .fetch_one(pool)
    .await
    .expect("the local target exists");
    assert_eq!(
        local,
        (
            htui_core::seed::LOCAL_TARGET_ID.0,
            "this box".to_owned(),
            "local".to_owned(),
            json!({}),
            None,
            true,
        ),
        "0040 seeds the one local target"
    );

    // Each refusal is checked by SQLSTATE and constraint name.
    let refused = |result: Result<sqlx::postgres::PgQueryResult, sqlx::Error>,
                   state: &str,
                   constraint: &str,
                   what: &str| {
        let err = result.expect_err(what);
        assert_eq!(
            refusal_of(&err),
            (state.to_owned(), constraint.to_owned()),
            "{what} is refused by {constraint} ({state})"
        );
    };
    refused(
        sqlx::query("INSERT INTO target (name, kind) VALUES ('another', 'local')")
            .execute(pool)
            .await,
        "23505",
        "uq_target_one_local",
        "a second local target",
    );
    let insert_box_row =
        |kind: &'static str, os: Option<&'static str>, parent: Option<uuid::Uuid>| {
            let id = uuid::Uuid::now_v7();
            sqlx::query(
            "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version, \
                              kind, parent_box_id) \
             VALUES ($1, $2, $3, $4, '', '', '', $5, $6)",
        )
        .bind(id)
        .bind(user)
        .bind(format!("HTUI-TEST-{}", id.simple()))
        .bind(os)
        .bind(kind)
        .bind(parent)
        .execute(pool)
        };
    refused(
        insert_box_row("machine", None, None).await,
        "23514",
        "chk_box_os_family",
        "a machine without an os_family",
    );
    refused(
        insert_box_row("container", Some("linux"), None).await,
        "23514",
        "chk_box_kind_parent",
        "a container without a parent",
    );
    refused(
        insert_box_row("machine", Some("linux"), Some(machine)).await,
        "23514",
        "chk_box_kind_parent",
        "a machine with a parent",
    );
    refused(
        insert_box_row("container", Some("solaris"), Some(machine)).await,
        "23514",
        "chk_box_os_family",
        "an os_family outside the three",
    );
    refused(
        sqlx::query("INSERT INTO target (name, kind, locator) VALUES ('list', 'ssh', '[]')")
            .execute(pool)
            .await,
        "23514",
        "chk_target_locator_object",
        "a locator that is not an object",
    );
    refused(
        sqlx::query("INSERT INTO target (name, kind) VALUES ('vm', 'vm')")
            .execute(pool)
            .await,
        "23514",
        "chk_target_kind",
        "an unknown target kind",
    );
    refused(
        sqlx::query("UPDATE target SET locator = '{\"host\": \"dev\"}' WHERE kind = 'local'")
            .execute(pool)
            .await,
        "23514",
        "chk_target_local_shape",
        "a local target with a locator",
    );
    refused(
        sqlx::query("UPDATE run SET target_source = 'item' WHERE id = $1")
            .bind(run)
            .execute(pool)
            .await,
        "23514",
        "chk_run_target_pair",
        "a target_source without a target_id",
    );
    refused(
        sqlx::query("UPDATE run SET target_id = $2, target_source = 'elsewhere' WHERE id = $1")
            .bind(run)
            .bind(htui_core::seed::LOCAL_TARGET_ID.0)
            .execute(pool)
            .await,
        "23514",
        "chk_run_target_source",
        "target_source = 'elsewhere'",
    );
    sqlx::query("UPDATE run SET target_id = $2, target_source = 'default' WHERE id = $1")
        .bind(run)
        .bind(htui_core::seed::LOCAL_TARGET_ID.0)
        .execute(pool)
        .await
        .expect("a run names the local target with its source");

    insert_box_row("container", None, Some(machine))
        .await
        .expect("a container under a machine may wait for its first probe without an os_family");

    for (table, constraint, definition) in [
        (
            "target",
            "chk_target_kind",
            "CHECK ((kind = ANY (ARRAY['local'::text, 'docker'::text, 'ssh'::text, \
             'ssh_docker'::text, 'enrolled'::text])))",
        ),
        (
            "target",
            "chk_target_locator_object",
            "CHECK ((jsonb_typeof(locator) = 'object'::text))",
        ),
        (
            "target",
            "chk_target_local_shape",
            "CHECK (((kind <> 'local'::text) OR ((box_id IS NULL) AND (locator = '{}'::jsonb) \
             AND (retired_at IS NULL))))",
        ),
        (
            "target",
            "fk_target_box",
            "FOREIGN KEY (box_id) REFERENCES box(id) ON DELETE RESTRICT",
        ),
        ("target", "uq_target_name", "UNIQUE (name)"),
        (
            "box",
            "chk_box_kind",
            "CHECK ((kind = ANY (ARRAY['machine'::text, 'container'::text])))",
        ),
        (
            "box",
            "chk_box_kind_parent",
            "CHECK (((kind = 'container'::text) = (parent_box_id IS NOT NULL)))",
        ),
        (
            "box",
            "chk_box_parent_not_self",
            "CHECK ((parent_box_id <> id))",
        ),
        (
            "box",
            "chk_box_os_family",
            "CHECK (\nCASE\n    WHEN (os_family IS NULL) THEN (kind = 'container'::text)\n    \
             ELSE (os_family = ANY (ARRAY['windows'::text, 'linux'::text, 'macos'::text]))\nEND)",
        ),
        (
            "box",
            "fk_box_parent",
            "FOREIGN KEY (parent_box_id) REFERENCES box(id) ON DELETE RESTRICT",
        ),
        (
            "run",
            "chk_run_target_source",
            "CHECK ((target_source = ANY (ARRAY['item'::text, 'workflow'::text, \
             'project'::text, 'workspace'::text, 'settings'::text, 'default'::text])))",
        ),
        (
            "run",
            "chk_run_target_pair",
            "CHECK (((target_id IS NULL) = (target_source IS NULL)))",
        ),
        (
            "project",
            "fk_project_target",
            "FOREIGN KEY (target_id) REFERENCES target(id) ON DELETE RESTRICT",
        ),
        (
            "step_graph",
            "fk_step_graph_target",
            "FOREIGN KEY (target_id) REFERENCES target(id) ON DELETE RESTRICT",
        ),
        (
            "item",
            "fk_item_target",
            "FOREIGN KEY (target_id) REFERENCES target(id) ON DELETE RESTRICT",
        ),
        (
            "run",
            "fk_run_target",
            "FOREIGN KEY (target_id) REFERENCES target(id) ON DELETE RESTRICT",
        ),
    ] {
        let actual: String = sqlx::query_scalar(
            "SELECT pg_get_constraintdef(oid) FROM pg_constraint \
              WHERE conrelid = $1::regclass AND conname = $2",
        )
        .bind(table)
        .bind(constraint)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|err| panic!("read {constraint}: {err}"));
        assert_eq!(actual, definition, "{constraint} is as 0040 writes it");
    }
    let old_check: Option<String> = sqlx::query_scalar(
        "SELECT conname::text FROM pg_constraint \
          WHERE conrelid = 'box'::regclass AND conname = 'box_os_family_check'",
    )
    .fetch_optional(pool)
    .await
    .expect("look for the 0001 os_family check");
    assert_eq!(
        old_check, None,
        "chk_box_os_family replaces box_os_family_check"
    );
    for (index, definition) in [
        (
            "uq_target_one_local",
            "CREATE UNIQUE INDEX uq_target_one_local ON public.target USING btree (kind) \
             WHERE (kind = 'local'::text)",
        ),
        (
            "idx_box_parent",
            "CREATE INDEX idx_box_parent ON public.box USING btree (parent_box_id) \
             WHERE (parent_box_id IS NOT NULL)",
        ),
        (
            "idx_project_target",
            "CREATE INDEX idx_project_target ON public.project USING btree (target_id) \
             WHERE (target_id IS NOT NULL)",
        ),
        (
            "idx_step_graph_target",
            "CREATE INDEX idx_step_graph_target ON public.step_graph USING btree (target_id) \
             WHERE (target_id IS NOT NULL)",
        ),
        (
            "idx_item_target",
            "CREATE INDEX idx_item_target ON public.item USING btree (target_id) \
             WHERE (target_id IS NOT NULL)",
        ),
        (
            "idx_run_target",
            "CREATE INDEX idx_run_target ON public.run USING btree (target_id) \
             WHERE (target_id IS NOT NULL)",
        ),
    ] {
        let actual: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' AND indexname = $1",
        )
        .bind(index)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|err| panic!("read {index}: {err}"));
        assert_eq!(actual, definition, "{index} is as 0040 writes it");
    }

    let docker: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO target (name, kind, updated_at) \
         VALUES ('docker here', 'docker', '2000-01-01T00:00:00Z') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("a docker target");
    sqlx::query("UPDATE target SET probe_error = 'no daemon' WHERE id = $1")
        .bind(docker)
        .execute(pool)
        .await
        .expect("update the docker target");
    let moved: bool = sqlx::query_scalar(
        "SELECT updated_at > '2000-01-01T00:00:00Z'::timestamptz FROM target WHERE id = $1",
    )
    .bind(docker)
    .fetch_one(pool)
    .await
    .expect("read target.updated_at");
    assert!(moved, "trg_target_updated_at moves updated_at on UPDATE");

    db.drop_db().await;
}

/// MOD-130 M1 P2: the row 0040 inserts is `htui_core::seed`'s local target, so `MemStore`'s
/// synthesised row and Postgres's agree.
#[tokio::test]
async fn migration_0040_seeds_the_code_seed() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let rows: Vec<(uuid::Uuid, String, String)> =
        sqlx::query_as("SELECT id, name, kind FROM target ORDER BY id")
            .fetch_all(&db.pool)
            .await
            .expect("read target");
    assert_eq!(
        rows,
        vec![(
            htui_core::seed::LOCAL_TARGET_ID.0,
            htui_core::seed::LOCAL_TARGET_NAME.to_owned(),
            htui_core::model::TargetKind::Local.as_str().to_owned(),
        )],
        "0040's one row is seed::LOCAL_TARGET_ID and LOCAL_TARGET_NAME"
    );

    db.drop_db().await;
}

/// Inserts one `toolbox_binding` row of `kind` through the 0041 columns; the result is the
/// statement's, so a refusal can be asserted.
async fn try_toolbox_row(
    pool: &sqlx::PgPool,
    kind: &str,
    ref_id: uuid::Uuid,
    keys: [Option<uuid::Uuid>; 4],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO toolbox_binding \
         (kind, ref_id, workspace_id, project_id, item_kind_id, phase_id) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(kind)
    .bind(ref_id)
    .bind(keys[0])
    .bind(keys[1])
    .bind(keys[2])
    .bind(keys[3])
    .execute(pool)
    .await
    .map(|_| ())
}

/// One `toolbox_binding` row as the 0041 test reads it: id, kind, ref_id, the four scope keys,
/// position, activation, globs.
type ToolboxRow = (
    uuid::Uuid,
    String,
    uuid::Uuid,
    Option<uuid::Uuid>,
    Option<uuid::Uuid>,
    Option<uuid::Uuid>,
    Option<uuid::Uuid>,
    i32,
    String,
    Vec<String>,
);

/// MOD-127 M1 (D2, D3): `0041_toolbox_binding.sql` over a populated v40 schema. The old rows keep
/// their ids, pins, positions, activations and globs under kind `skill`; the old table and its
/// column are gone; the scope-shape CHECK admits the five valid shapes and refuses the others
/// under its own name; the unique key counts every key and treats NULLs as equal; the kind CHECK
/// admits only `skill`; `ref_id` has no foreign key; the workspace and item kind cascade to their
/// rows; and an update moves `updated_at`.
#[tokio::test]
async fn migration_0041_renames_skill_binding_into_toolbox_binding() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(40, &db.pool)
        .await
        .expect("apply 0001 through 0040");
    let pool = &db.pool;
    let user = insert_user(pool, "mod127").await;
    let pk = plant_project_kind(pool, user, "toolbox").await;
    let (project, kind) = pk;
    let graph = insert_graph(pool, project, "feature").await;
    let phase = insert_phase(pool, graph, 0, "implement", 1, 0).await;
    let skill = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO skill (id, name, created_by) VALUES ($1, 'house', $2)")
        .bind(skill)
        .bind(user)
        .execute(pool)
        .await
        .expect("insert a skill");
    let (global_row, project_row, phase_row) = (
        uuid::Uuid::now_v7(),
        uuid::Uuid::now_v7(),
        uuid::Uuid::now_v7(),
    );
    for (id, project_id, phase_id, position, activation, globs) in [
        (global_row, None, None, 5, "always", Vec::<String>::new()),
        (
            project_row,
            Some(project),
            None,
            2,
            "glob",
            vec!["**/*.rs".to_owned()],
        ),
        (phase_row, Some(project), Some(phase), 0, "off", Vec::new()),
    ] {
        sqlx::query(
            "INSERT INTO skill_binding \
             (id, skill_id, project_id, phase_id, position, activation, globs) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(id)
        .bind(skill)
        .bind(project_id)
        .bind(phase_id)
        .bind(position)
        .bind(activation)
        .bind(globs)
        .execute(pool)
        .await
        .expect("insert an old-shape row");
    }

    MIGRATOR.run_to(41, pool).await.expect("apply 0041");

    let old: Option<String> = sqlx::query_scalar("SELECT to_regclass('skill_binding')::text")
        .fetch_one(pool)
        .await
        .expect("ask for the old table");
    assert_eq!(old, None, "the old table is renamed away");
    let kept: Vec<ToolboxRow> = sqlx::query_as(
        "SELECT id, kind, ref_id, workspace_id, project_id, item_kind_id, phase_id, position, \
                activation, globs \
           FROM toolbox_binding ORDER BY position DESC",
    )
    .fetch_all(pool)
    .await
    .expect("read the renamed rows");
    assert_eq!(
        kept,
        vec![
            (
                global_row,
                "skill".to_owned(),
                skill,
                None,
                None,
                None,
                None,
                5,
                "always".to_owned(),
                Vec::new()
            ),
            (
                project_row,
                "skill".to_owned(),
                skill,
                None,
                Some(project),
                None,
                None,
                2,
                "glob".to_owned(),
                vec!["**/*.rs".to_owned()]
            ),
            (
                phase_row,
                "skill".to_owned(),
                skill,
                None,
                Some(project),
                None,
                Some(phase),
                0,
                "off".to_owned(),
                Vec::new()
            ),
        ],
        "the old rows keep their ids and columns, gain kind skill and no workspace or item kind"
    );

    // The five valid shapes beside one skill, each once.
    let other = uuid::Uuid::now_v7();
    let workspace = insert_workspace(pool, user, "toolbox-ws").await;
    for (what, keys) in [
        ("a workspace row", [Some(workspace), None, None, None]),
        ("an item-kind row", [None, Some(project), Some(kind), None]),
    ] {
        try_toolbox_row(pool, "skill", other, keys)
            .await
            .unwrap_or_else(|err| panic!("{what} is admitted: {err}"));
    }
    // `ref_id` names no skill: the foreign key went with the rename (D3).
    assert_eq!(
        common::count(pool, "toolbox_binding").await,
        5,
        "the two new shapes landed, one of them against a ref_id no skill has"
    );

    for (what, keys) in [
        (
            "a workspace with a project",
            [Some(workspace), Some(project), None, None],
        ),
        (
            "a workspace with an item kind",
            [Some(workspace), Some(project), Some(kind), None],
        ),
        (
            "an item kind without a project",
            [None, None, Some(kind), None],
        ),
        (
            "an item kind with a phase",
            [None, Some(project), Some(kind), Some(phase)],
        ),
        (
            "a workspace with a phase",
            [Some(workspace), None, None, Some(phase)],
        ),
    ] {
        let refused = try_toolbox_row(pool, "skill", uuid::Uuid::now_v7(), keys)
            .await
            .expect_err("a shape the levels do not name is refused");
        // A phase without a project is the older CHECK's to refuse; the rest are the new one's.
        let text = refused_by(refused);
        assert!(
            text.starts_with("toolbox_binding_scope_shape: ")
                || text.starts_with("toolbox_binding_phase_needs_project: "),
            "{what}: refused by a scope check, got {text}"
        );
    }
    assert_refused_by(
        try_toolbox_row(
            pool,
            "skill",
            uuid::Uuid::now_v7(),
            [Some(workspace), Some(project), None, None],
        )
        .await
        .expect_err("refused"),
        "toolbox_binding_scope_shape",
        "a workspace with a project",
    );
    assert_refused_by(
        try_toolbox_row(
            pool,
            "skill",
            uuid::Uuid::now_v7(),
            [None, Some(project), Some(kind), Some(phase)],
        )
        .await
        .expect_err("refused"),
        "toolbox_binding_scope_shape",
        "an item kind with a phase",
    );
    assert_refused_by(
        try_toolbox_row(
            pool,
            "skill",
            uuid::Uuid::now_v7(),
            [None, None, Some(kind), None],
        )
        .await
        .expect_err("refused"),
        "toolbox_binding_scope_shape",
        "an item kind without a project",
    );
    assert_refused_by(
        try_toolbox_row(pool, "mcp", uuid::Uuid::now_v7(), [None, None, None, None])
            .await
            .expect_err("refused"),
        "toolbox_binding_kind_check",
        "a kind M1 does not know",
    );
    assert_refused_by(
        try_toolbox_row(pool, "skill", other, [Some(workspace), None, None, None])
            .await
            .expect_err("refused"),
        "toolbox_binding_key",
        "a second workspace row of one entry",
    );
    assert_refused_by(
        try_toolbox_row(pool, "skill", skill, [None, None, None, None])
            .await
            .expect_err("refused"),
        "toolbox_binding_key",
        "a second global row of one entry (NULLs are equal in the key)",
    );
    assert_eq!(
        common::count(pool, "toolbox_binding").await,
        5,
        "the refusals wrote nothing"
    );

    let before: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM toolbox_binding WHERE id = $1")
            .bind(project_row)
            .fetch_one(pool)
            .await
            .expect("read updated_at");
    sqlx::query("UPDATE toolbox_binding SET position = 3 WHERE id = $1")
        .bind(project_row)
        .execute(pool)
        .await
        .expect("update a row");
    let after: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM toolbox_binding WHERE id = $1")
            .bind(project_row)
            .fetch_one(pool)
            .await
            .expect("read updated_at");
    assert!(after > before, "the renamed trigger still moves updated_at");

    sqlx::query("DELETE FROM workspace WHERE id = $1")
        .bind(workspace)
        .execute(pool)
        .await
        .expect("delete the workspace");
    assert_eq!(
        common::count(pool, "toolbox_binding").await,
        4,
        "a workspace's row goes with it"
    );
    sqlx::query("DELETE FROM item_kind WHERE id = $1")
        .bind(kind)
        .execute(pool)
        .await
        .expect("delete the item kind");
    assert_eq!(
        common::count(pool, "toolbox_binding").await,
        3,
        "an item kind's row goes with it"
    );
    sqlx::query("DELETE FROM project WHERE id = $1")
        .bind(project)
        .execute(pool)
        .await
        .expect("delete the project");
    assert_eq!(
        common::count(pool, "toolbox_binding").await,
        1,
        "a project's rows go with it and the global row stays"
    );

    db.drop_db().await;
}

/// One `toolbox_binding` row as the 0042 test reads it: kind, ref_id, pin, activation, globs.
type SkillRowShape = (String, uuid::Uuid, Option<i32>, String, Vec<String>);

/// MOD-127 M2 (D2, D4, D10): `0042_mcp_server.sql` over a populated v41 schema. A skill's
/// attachment keeps its pin and globs; `mcp_server` exists and moves `updated_at` on update; the
/// `kind` CHECK now admits `mcp_server` (and still refuses a third kind) and the shape CHECK
/// refuses a pinned, glob or globbed `mcp_server` attachment under its own name; and
/// `run_step.trim_record` is restated for record v 6.
#[tokio::test]
async fn migration_0042_adds_mcp_server_and_the_second_kind() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(41, &db.pool)
        .await
        .expect("apply 0001 through 0041");
    let pool = &db.pool;
    let user = insert_user(pool, "mod127m2").await;
    let skill = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO skill (id, name, created_by) VALUES ($1, 'house', $2)")
        .bind(skill)
        .bind(user)
        .execute(pool)
        .await
        .expect("insert a skill");
    sqlx::query(
        "INSERT INTO toolbox_binding (kind, ref_id, pinned_version, activation, globs) \
         VALUES ('skill', $1, 3, 'glob', ARRAY['**/*.rs'])",
    )
    .bind(skill)
    .execute(pool)
    .await
    .expect("insert a pinned glob skill row");

    MIGRATOR.run_to(42, pool).await.expect("apply 0042");

    let kept: Vec<SkillRowShape> = sqlx::query_as(
        "SELECT kind, ref_id, pinned_version, activation, globs FROM toolbox_binding",
    )
    .fetch_all(pool)
    .await
    .expect("read the rows");
    assert_eq!(
        kept,
        vec![(
            "skill".to_owned(),
            skill,
            Some(3),
            "glob".to_owned(),
            vec!["**/*.rs".to_owned()]
        )],
        "the skill row keeps its pin, activation and globs"
    );
    assert_eq!(
        common::count(pool, "mcp_server").await,
        0,
        "a new, empty table"
    );

    let server = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO mcp_server (id, name, transport, command, created_by, updated_at) \
         VALUES ($1, 'docs', 'stdio', 'mcp-docs', $2, '2000-01-01T00:00:00Z')",
    )
    .bind(server)
    .bind(user)
    .execute(pool)
    .await
    .expect("insert a stdio server");
    sqlx::query("UPDATE mcp_server SET description = 'x' WHERE id = $1")
        .bind(server)
        .execute(pool)
        .await
        .expect("update the server");
    let moved: bool = sqlx::query_scalar(
        "SELECT updated_at > '2000-01-01T00:00:00Z'::timestamptz FROM mcp_server WHERE id = $1",
    )
    .bind(server)
    .fetch_one(pool)
    .await
    .expect("read mcp_server.updated_at");
    assert!(
        moved,
        "trg_mcp_server_updated_at moves updated_at on UPDATE"
    );
    assert_refused_by(
        sqlx::query(
            "INSERT INTO mcp_server (id, name, transport, command, created_by) \
             VALUES ($1, 'docs', 'stdio', 'other', $2)",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(user)
        .execute(pool)
        .await
        .expect_err("refused"),
        "mcp_server_name_key",
        "a second server of one name",
    );

    try_toolbox_row(pool, "mcp_server", server, [None, None, None, None])
        .await
        .expect("the kind CHECK admits mcp_server");
    assert_refused_by(
        try_toolbox_row(pool, "persona", server, [None, None, None, None])
            .await
            .expect_err("refused"),
        "toolbox_binding_kind_check",
        "a third kind",
    );
    for (what, pin, activation, globs) in [
        ("a pinned server", Some(1), "always", Vec::<String>::new()),
        ("a glob server", None, "glob", vec!["**/*.rs".to_owned()]),
        (
            "globs under always",
            None,
            "always",
            vec!["**/*.rs".to_owned()],
        ),
    ] {
        let err = sqlx::query(
            "INSERT INTO toolbox_binding (kind, ref_id, pinned_version, activation, globs) \
             VALUES ('mcp_server', $1, $2, $3, $4)",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(pin)
        .bind(activation)
        .bind(globs)
        .execute(pool)
        .await
        .expect_err("refused");
        assert_refused_by(err, "toolbox_binding_mcp_shape", what);
    }
    assert_refused_by(
        sqlx::query(
            "INSERT INTO toolbox_binding (kind, ref_id, activation, languages) \
             VALUES ('mcp_server', $1, 'always', ARRAY['rust'])",
        )
        .bind(uuid::Uuid::now_v7())
        .execute(pool)
        .await
        .expect_err("refused"),
        "toolbox_binding_mcp_shape",
        "languages under always",
    );

    let comment: Option<String> = sqlx::query_scalar(
        "SELECT col_description('run_step'::regclass, \
                (SELECT attnum FROM pg_attribute \
                  WHERE attrelid = 'run_step'::regclass AND attname = 'trim_record'))",
    )
    .fetch_one(pool)
    .await
    .expect("read the trim_record comment");
    let comment = comment.expect("trim_record carries a comment");
    assert!(
        comment.contains("v 6") && comment.contains("mcp_choices[]"),
        "0042 restates run_step.trim_record for record v 6"
    );

    db.drop_db().await;
}

/// Inserts one `run_collect` row of `(run, repo)` in `state`, with `tip` and `refusal` as given and
/// `base` as given (MOD-132 M2 P5); the CHECKs' cases read its error.
async fn insert_run_collect(
    pool: &sqlx::PgPool,
    (run, repo): (uuid::Uuid, uuid::Uuid),
    (state, base): (&str, &str),
    tip: Option<&str>,
    refusal: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO run_collect (run_id, repo_id, target_dir, run_branch, base, local_branch, \
                                  state, tip, refusal) \
         VALUES ($1, $2, 'htui-runs/r/x', 'htui/run/r', $3, 'htui/item/MOD-1', $4, $5, $6)",
    )
    .bind(run)
    .bind(repo)
    .bind(base)
    .bind(state)
    .bind(tip)
    .bind(refusal)
    .execute(pool)
    .await
    .map(|_| ())
}

/// MOD-132 M2 (P5): `0043_run_collect.sql` over a populated v42 schema. The columns are as P5
/// writes them; the CHECKs refuse an unknown state, a base that is no hash, a `refused` row
/// without its reason, a reason off `refused`, and a `collected` or `needs_consent` row without a
/// tip; a second row of one (run, repo) is refused; and a row goes with its run, and with its
/// project's delete, whose deferred repo key does not refuse it, while a bare repo delete is.
#[tokio::test]
async fn migration_0043_creates_run_collect() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(42, &db.pool)
        .await
        .expect("apply 0001 through 0042");
    let pool = &db.pool;
    let user = insert_user(pool, "mod132").await;
    let (project, _) = plant_project_kind(pool, user, "collected").await;
    let box_id = insert_box(pool, user).await;
    let repo: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO repo (project_id, name, remote_url) \
         VALUES ($1, 'core', 'git@example.invalid:core.git') RETURNING id",
    )
    .bind(project)
    .fetch_one(pool)
    .await
    .expect("plant a v42 repo");
    let run = insert_run(pool, project, "graph", "done", box_id, user).await;

    MIGRATOR.run_to(43, pool).await.expect("apply 0043");

    let columns: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT column_name::text, data_type::text, is_nullable::text \
           FROM information_schema.columns \
          WHERE table_schema = 'public' AND table_name = 'run_collect' \
          ORDER BY ordinal_position",
    )
    .fetch_all(pool)
    .await
    .expect("read run_collect's columns");
    let expected: Vec<(String, String, String)> = [
        ("run_id", "uuid", "NO"),
        ("repo_id", "uuid", "NO"),
        ("target_dir", "text", "NO"),
        ("run_branch", "text", "NO"),
        ("base", "text", "NO"),
        ("local_branch", "text", "NO"),
        ("state", "text", "NO"),
        ("tip", "text", "YES"),
        ("rewritten_from", "text", "YES"),
        ("config_paths", "ARRAY", "NO"),
        ("refusal", "text", "YES"),
        ("consent", "jsonb", "YES"),
        ("requested_by", "uuid", "YES"),
        ("requested_at", "timestamp with time zone", "YES"),
        ("updated_at", "timestamp with time zone", "NO"),
    ]
    .into_iter()
    .map(|(name, kind, nullable)| (name.to_owned(), kind.to_owned(), nullable.to_owned()))
    .collect();
    assert_eq!(columns, expected, "run_collect is as P5 writes it");
    let index: String = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes \
          WHERE schemaname = 'public' AND indexname = 'idx_run_collect_requested'",
    )
    .fetch_one(pool)
    .await
    .expect("read idx_run_collect_requested");
    assert_eq!(
        index,
        "CREATE INDEX idx_run_collect_requested ON public.run_collect USING btree (run_id) \
         WHERE (state = 'requested'::text)",
        "pending_collects' index"
    );

    const BASE: &str = "1111111111111111111111111111111111111111";
    const TIP: &str = "2222222222222222222222222222222222222222";
    let key = (run, repo);
    let err = insert_run_collect(pool, key, ("done", BASE), None, None)
        .await
        .expect_err("an unknown state is refused");
    assert_refused_by(err, "chk_run_collect_state", "run_collect.state = 'done'");
    for base in ["main", "1111", "ABCDEF0123456789ABCDEF0123456789ABCDEF01"] {
        let err = insert_run_collect(pool, key, ("prepared", base), None, None)
            .await
            .expect_err("a base that is no hash is refused");
        assert_refused_by(err, "chk_run_collect_base", "a base that is no hash");
    }
    let err = insert_run_collect(pool, key, ("refused", BASE), None, None)
        .await
        .expect_err("a refusal without its reason is refused");
    assert_refused_by(err, "chk_run_collect_refusal", "refused with no refusal");
    for state in ["prepared", "waiting", "requested", "nothing"] {
        let err = insert_run_collect(pool, key, (state, BASE), None, Some("why"))
            .await
            .expect_err("a reason off `refused` is refused");
        assert_refused_by(err, "chk_run_collect_refusal", "a reason off `refused`");
    }
    for state in ["collected", "needs_consent"] {
        let err = insert_run_collect(pool, key, (state, BASE), None, None)
            .await
            .expect_err("a tip is needed");
        assert_refused_by(err, "chk_run_collect_tip", "no tip on a collected row");
    }
    insert_run_collect(pool, key, ("refused", BASE), None, Some("unreachable"))
        .await
        .expect("a refused row with its reason");
    let err = insert_run_collect(pool, key, ("collected", BASE), Some(TIP), None)
        .await
        .expect_err("a second row of the run and repo is refused");
    assert_refused_by(err, "run_collect_pkey", "the same (run, repo) twice");
    let (state, paths): (String, Vec<String>) =
        sqlx::query_as("SELECT state, config_paths FROM run_collect WHERE run_id = $1")
            .bind(run)
            .fetch_one(pool)
            .await
            .expect("read the row");
    assert_eq!(
        (state.as_str(), paths),
        ("refused", Vec::new()),
        "config_paths defaults to empty"
    );

    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect("delete the run");
    assert_eq!(
        common::count(pool, "run_collect").await,
        0,
        "a run's delete takes its rows"
    );
    let other = insert_run(pool, project, "graph", "done", box_id, user).await;
    insert_run_collect(pool, (other, repo), ("collected", BASE), Some(TIP), None)
        .await
        .expect("a row of another run");
    let err = sqlx::query("DELETE FROM repo WHERE id = $1")
        .bind(repo)
        .execute(pool)
        .await
        .expect_err("a repo delete that leaves a row is refused");
    assert_eq!(
        refusal_of(&err),
        ("23503".to_owned(), "run_collect_repo_id_fkey".to_owned()),
        "the deferred repo key refuses it at commit"
    );
    sqlx::query("DELETE FROM project WHERE id = $1")
        .bind(project)
        .execute(pool)
        .await
        .expect("a project delete is not refused by the row's repo key");
    assert_eq!(
        common::count(pool, "run_collect").await,
        0,
        "a project's delete takes its rows"
    );

    db.drop_db().await;
}

/// MOD-127 M3 (D3, D4, D5, D10): `0044_command_env_preset.sql` over a populated v43 schema. A
/// skill's and a server's attachments stand as they were; `command` and `env_preset` exist and move
/// `updated_at` on update; a blank body and an empty entry list are refused under their CHECKs'
/// names; the `kind` CHECK admits the two new kinds (and still refuses a fifth); the entry shape
/// CHECK refuses a pinned, glob or globbed attachment of either; and `run_step.trim_record` is
/// restated for record v 7.
#[tokio::test]
async fn migration_0044_adds_command_and_env_preset_and_two_kinds() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(43, &db.pool)
        .await
        .expect("apply 0001 through 0043");
    let pool = &db.pool;
    let user = insert_user(pool, "mod127m3").await;
    let skill = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO skill (id, name, created_by) VALUES ($1, 'house', $2)")
        .bind(skill)
        .bind(user)
        .execute(pool)
        .await
        .expect("insert a skill");
    sqlx::query(
        "INSERT INTO toolbox_binding (kind, ref_id, pinned_version, activation, globs) \
         VALUES ('skill', $1, 3, 'glob', ARRAY['**/*.rs'])",
    )
    .bind(skill)
    .execute(pool)
    .await
    .expect("insert a pinned glob skill row");
    let server = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO toolbox_binding (kind, ref_id, activation) VALUES ('mcp_server', $1, 'off')",
    )
    .bind(server)
    .execute(pool)
    .await
    .expect("insert a server row");
    let before: Vec<SkillRowShape> = sqlx::query_as(
        "SELECT kind, ref_id, pinned_version, activation, globs FROM toolbox_binding ORDER BY kind",
    )
    .fetch_all(pool)
    .await
    .expect("read the rows");

    MIGRATOR.run_to(44, pool).await.expect("apply 0044");

    let after: Vec<SkillRowShape> = sqlx::query_as(
        "SELECT kind, ref_id, pinned_version, activation, globs FROM toolbox_binding ORDER BY kind",
    )
    .fetch_all(pool)
    .await
    .expect("read the rows");
    assert_eq!(
        after, before,
        "0044 leaves the existing attachments as they were"
    );

    let command = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO command (id, name, body, created_by, updated_at) \
         VALUES ($1, 'review', 'Review the diff.', $2, '2000-01-01T00:00:00Z')",
    )
    .bind(command)
    .bind(user)
    .execute(pool)
    .await
    .expect("insert a command");
    let preset = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO env_preset (id, name, entries, created_by, updated_at) \
         VALUES ($1, 'fast', '[[\"MODE\", {\"literal\": \"fast\"}]]', $2, \
                 '2000-01-01T00:00:00Z')",
    )
    .bind(preset)
    .bind(user)
    .execute(pool)
    .await
    .expect("insert an env preset");
    for (table, id, update, read) in [
        (
            "command",
            command,
            "UPDATE command SET description = 'x' WHERE id = $1",
            "SELECT updated_at > '2000-01-01T00:00:00Z'::timestamptz FROM command WHERE id = $1",
        ),
        (
            "env_preset",
            preset,
            "UPDATE env_preset SET description = 'x' WHERE id = $1",
            "SELECT updated_at > '2000-01-01T00:00:00Z'::timestamptz FROM env_preset WHERE id = $1",
        ),
    ] {
        sqlx::query(update)
            .bind(id)
            .execute(pool)
            .await
            .unwrap_or_else(|err| panic!("update the {table} row: {err}"));
        let moved: bool = sqlx::query_scalar(read)
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap_or_else(|err| panic!("read {table}.updated_at: {err}"));
        assert!(moved, "trg_{table}_updated_at moves updated_at on UPDATE");
    }
    for (what, statement, constraint) in [
        (
            "a blank body",
            "INSERT INTO command (id, name, body, created_by) VALUES ($1, 'blank', ' \n ', $2)",
            "command_body_check",
        ),
        (
            "a second command of one name",
            "INSERT INTO command (id, name, body, created_by) VALUES ($1, 'review', 'x', $2)",
            "command_name_key",
        ),
        (
            "an empty entry list",
            "INSERT INTO env_preset (id, name, entries, created_by) VALUES ($1, 'none', '[]', $2)",
            "env_preset_entries_check",
        ),
        (
            "a second preset of one name",
            "INSERT INTO env_preset (id, name, entries, created_by) \
             VALUES ($1, 'fast', '[[\"A\", {\"literal\": \"1\"}]]', $2)",
            "env_preset_name_key",
        ),
    ] {
        let err = sqlx::query(statement)
            .bind(uuid::Uuid::now_v7())
            .bind(user)
            .execute(pool)
            .await
            .expect_err("refused");
        assert_refused_by(err, constraint, what);
    }

    for (kind, id) in [("command", command), ("env_preset", preset)] {
        try_toolbox_row(pool, kind, id, [None, None, None, None])
            .await
            .unwrap_or_else(|err| panic!("the kind CHECK admits {kind}: {err}"));
        for (what, pin, activation, globs) in [
            ("a pin", Some(1), "always", Vec::<String>::new()),
            ("glob activation", None, "glob", vec!["**/*.rs".to_owned()]),
            (
                "globs under always",
                None,
                "always",
                vec!["**/*.rs".to_owned()],
            ),
        ] {
            let err = sqlx::query(
                "INSERT INTO toolbox_binding (kind, ref_id, pinned_version, activation, globs) \
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(kind)
            .bind(uuid::Uuid::now_v7())
            .bind(pin)
            .bind(activation)
            .bind(globs)
            .execute(pool)
            .await
            .expect_err("refused");
            assert_refused_by(
                err,
                "toolbox_binding_entry_shape",
                &format!("{kind}: {what}"),
            );
        }
        let err = sqlx::query(
            "INSERT INTO toolbox_binding (kind, ref_id, activation, languages) \
             VALUES ($1, $2, 'off', ARRAY['rust'])",
        )
        .bind(kind)
        .bind(uuid::Uuid::now_v7())
        .execute(pool)
        .await
        .expect_err("refused");
        assert_refused_by(
            err,
            "toolbox_binding_entry_shape",
            &format!("{kind}: languages under off"),
        );
    }
    assert_refused_by(
        try_toolbox_row(pool, "persona", command, [None, None, None, None])
            .await
            .expect_err("refused"),
        "toolbox_binding_kind_check",
        "a fifth kind",
    );

    let comment: Option<String> = sqlx::query_scalar(
        "SELECT col_description('run_step'::regclass, \
                (SELECT attnum FROM pg_attribute \
                  WHERE attrelid = 'run_step'::regclass AND attname = 'trim_record'))",
    )
    .fetch_one(pool)
    .await
    .expect("read the trim_record comment");
    let comment = comment.expect("trim_record carries a comment");
    assert!(
        comment.contains("v 7")
            && comment.contains("command_choices[]")
            && comment.contains("env_choices[]"),
        "0044 restates run_step.trim_record for record v 7"
    );

    db.drop_db().await;
}

/// MOD-132 M3 (P1): `0045_run_collect_local_tip.sql` over a v44 schema holding a `needs_consent`
/// row. `local_tip` is a nullable text column, the old row's is NULL, and
/// `chk_run_collect_local_tip` refuses a value that is no hash while a hash passes.
#[tokio::test]
async fn migration_0045_adds_run_collect_local_tip() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(44, &db.pool)
        .await
        .expect("apply 0001 through 0044");
    let pool = &db.pool;
    let user = insert_user(pool, "mod132m3").await;
    let (project, _) = plant_project_kind(pool, user, "consented").await;
    let box_id = insert_box(pool, user).await;
    let repo: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO repo (project_id, name, remote_url) \
         VALUES ($1, 'core', 'git@example.invalid:core.git') RETURNING id",
    )
    .bind(project)
    .fetch_one(pool)
    .await
    .expect("plant a v44 repo");
    let run = insert_run(pool, project, "graph", "done", box_id, user).await;
    const BASE: &str = "1111111111111111111111111111111111111111";
    const TIP: &str = "2222222222222222222222222222222222222222";
    const LOCAL: &str = "3333333333333333333333333333333333333333";
    insert_run_collect(pool, (run, repo), ("needs_consent", BASE), Some(TIP), None)
        .await
        .expect("a v44 needs_consent row");

    MIGRATOR.run_to(45, pool).await.expect("apply 0045");

    let column: (String, String) = sqlx::query_as(
        "SELECT data_type::text, is_nullable::text \
           FROM information_schema.columns \
          WHERE table_schema = 'public' AND table_name = 'run_collect' \
            AND column_name = 'local_tip'",
    )
    .fetch_one(pool)
    .await
    .expect("read run_collect.local_tip");
    assert_eq!(
        column,
        ("text".to_owned(), "YES".to_owned()),
        "local_tip is nullable text"
    );
    let local_tip = async || -> Option<String> {
        sqlx::query_scalar("SELECT local_tip FROM run_collect WHERE run_id = $1")
            .bind(run)
            .fetch_one(pool)
            .await
            .expect("read the row's local tip")
    };
    assert_eq!(local_tip().await, None, "the v44 row's local tip is NULL");
    let set = async |tip: &str| {
        sqlx::query("UPDATE run_collect SET local_tip = $2 WHERE run_id = $1")
            .bind(run)
            .bind(tip)
            .execute(pool)
            .await
            .map(|_| ())
    };
    for tip in ["main", "3333", "ABCDEF0123456789ABCDEF0123456789ABCDEF01"] {
        let err = set(tip).await.expect_err("a local tip that is no hash");
        assert_refused_by(
            err,
            "chk_run_collect_local_tip",
            "a local tip that is no hash",
        );
    }
    set(LOCAL).await.expect("a hash passes");
    assert_eq!(local_tip().await.as_deref(), Some(LOCAL));

    db.drop_db().await;
}
