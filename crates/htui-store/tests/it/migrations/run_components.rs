//! The `run_components` topic of `migrations`.

use super::*;

/// Inserts a `queued` (or `status`) graph run of `item` with the MOD-143 S4 parent pair as
/// given, straight through SQL so only `0052_subgraph_nodes.sql`'s rules decide.
#[expect(
    clippy::too_many_arguments,
    reason = "a test helper planting one row; a struct would only rename the columns"
)]
async fn insert_child_run(
    pool: &sqlx::PgPool,
    project: uuid::Uuid,
    item: uuid::Uuid,
    status: &str,
    box_id: uuid::Uuid,
    user: uuid::Uuid,
    parent_run: Option<uuid::Uuid>,
    parent_step: Option<uuid::Uuid>,
) -> Result<uuid::Uuid, sqlx::Error> {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id, \
                          graph_snapshot, started_by, queued_at, finished_at, parent_run_id, \
                          parent_step_id) \
         VALUES ($1, $2, $3, 'graph', 'manual', $4, $5, '{}'::jsonb, $6, clock_timestamp(), \
                 CASE WHEN $4 IN ('done','failed','cancelled') THEN clock_timestamp() END, $7, $8)",
    )
    .bind(id)
    .bind(project)
    .bind(item)
    .bind(status)
    .bind(box_id)
    .bind(user)
    .bind(parent_run)
    .bind(parent_step)
    .execute(pool)
    .await?;
    Ok(id)
}

/// MOD-143 T1 (plan S1, S4): `0052_subgraph_nodes.sql` over a v51 schema holding a running
/// parent run with a `subgraph` step. `run_status_check` lists `waiting` after `stopped`; a half
/// pair is refused by `chk_run_parent_pair`, a step of another run by `fk_run_parent_step`, and a
/// second child of one `(step, item)` by `uq_run_parent_step_item`; deleting the step clears both
/// columns; `uq_run_item_live` refuses a second live run over a `waiting` one, and the unblock
/// trigger's live list names `waiting`.
#[tokio::test]
async fn migration_0052_adds_waiting_and_the_run_parent_link() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(51, &db.pool)
        .await
        .expect("apply 0001 through 0051");
    let pool = &db.pool;
    let user = insert_user(pool, "mod143t1").await;
    let pk = plant_project_kind(pool, user, "subgraphs").await;
    let box_id = insert_box(pool, user).await;
    let parent_item = plant_item(pool, pk, 1, "open", None, user).await;
    let child_item = plant_item(pool, pk, 2, "open", None, user).await;
    let other_item = plant_item(pool, pk, 3, "open", None, user).await;
    let at = "2026-11-18T00:00:00Z";
    let parent = insert_item_run(
        pool,
        pk.0,
        parent_item,
        "graph",
        "running",
        at,
        box_id,
        user,
    )
    .await
    .expect("plant a v51 parent run");
    let step = insert_role_step(pool, parent, 0, "subgraph", None, None)
        .await
        .expect("plant a v51 subgraph step");
    let other = insert_item_run(pool, pk.0, other_item, "graph", "running", at, box_id, user)
        .await
        .expect("plant a second v51 run");
    let elsewhere = insert_role_step(pool, other, 0, "subgraph", None, None)
        .await
        .expect("plant a step of the second run");

    MIGRATOR.run_to(52, pool).await.expect("apply 0052");

    let status: String = sqlx::query_scalar(
        "SELECT pg_get_constraintdef(oid) FROM pg_constraint \
          WHERE conrelid = 'run'::regclass AND conname = 'run_status_check'",
    )
    .fetch_one(pool)
    .await
    .expect("read run's status CHECK");
    assert_eq!(
        status,
        "CHECK ((status = ANY (ARRAY['queued'::text, 'running'::text, \
         'awaiting_approval'::text, 'stopped'::text, 'waiting'::text, 'done'::text, \
         'failed'::text, 'cancelled'::text])))",
        "run's status CHECK lists RunStatus::ALL in order, `waiting` after `stopped`"
    );

    let child = async |status: &str, run: Option<uuid::Uuid>, step: Option<uuid::Uuid>| {
        insert_child_run(pool, pk.0, child_item, status, box_id, user, run, step).await
    };
    for (run, step, what) in [
        (Some(parent), None, "a parent run without its step"),
        (None, Some(step), "a parent step without its run"),
    ] {
        let err = child("queued", run, step).await.expect_err(what);
        assert_refused_by(err, "chk_run_parent_pair", what);
    }
    let err = child("queued", Some(parent), Some(elsewhere))
        .await
        .expect_err("a step of another run");
    assert_refused_by(err, "fk_run_parent_step", "a step of another run");
    let err = child("queued", Some(parent), Some(uuid::Uuid::now_v7()))
        .await
        .expect_err("an unknown step");
    assert_refused_by(err, "fk_run_parent_step", "an unknown step");

    let first = child("failed", Some(parent), Some(step))
        .await
        .expect("a child run under the parent's step is admitted");
    let err = child("queued", Some(parent), Some(step))
        .await
        .expect_err("a second child of one (step, item)");
    assert_refused_by(
        err,
        "uq_run_parent_step_item",
        "a second child of one (step, item)",
    );
    child("queued", None, None)
        .await
        .expect("an unlinked run of the same item is admitted");

    sqlx::query("UPDATE run SET status = 'waiting' WHERE id = $1")
        .bind(parent)
        .execute(pool)
        .await
        .expect("a running run moves to waiting");
    let err = insert_item_run(pool, pk.0, parent_item, "graph", "queued", at, box_id, user)
        .await
        .expect_err("a second live run over a waiting one");
    assert_refused_by(
        err,
        "uq_run_item_live",
        "a second live run over a waiting one",
    );
    let trigger: String =
        sqlx::query_scalar("SELECT pg_get_functiondef('activity_item_update'::regproc)")
            .fetch_one(pool)
            .await
            .expect("read the unblock trigger's function");
    assert!(
        trigger.contains("'queued', 'running', 'awaiting_approval', 'stopped', 'waiting'"),
        "the unblock trigger's live list names waiting: {trigger}"
    );

    sqlx::query("DELETE FROM run_step WHERE id = $1")
        .bind(step)
        .execute(pool)
        .await
        .expect("delete the subgraph step");
    let link: (Option<uuid::Uuid>, Option<uuid::Uuid>) =
        sqlx::query_as("SELECT parent_run_id, parent_step_id FROM run WHERE id = $1")
            .bind(first)
            .fetch_one(pool)
            .await
            .expect("read the child's link");
    assert_eq!(link, (None, None), "a deleted step clears both columns");

    let uncommented: Vec<String> = sqlx::query_scalar(
        "SELECT a.attname::text FROM pg_attribute a \
          WHERE a.attrelid = 'run'::regclass \
            AND a.attname IN ('parent_run_id', 'parent_step_id') \
            AND coalesce(col_description(a.attrelid, a.attnum), '') NOT LIKE 'MOD-143 S4: %' \
          ORDER BY a.attnum",
    )
    .fetch_all(pool)
    .await
    .expect("read the column comments");
    assert!(
        uncommented.is_empty(),
        "both columns' comments start `MOD-143 S4: `, these do not: {uncommented:?}"
    );

    db.drop_db().await;
}

/// MOD-143 T1 (plan S6): `0052_subgraph_nodes.sql`'s `step_graph_phase` columns. A subgraph node
/// naming another graph is admitted with either source; an unknown source, a half pair, a split
/// or palette node, a node naming its own graph and an unknown graph are each refused by the one
/// rule that names them.
#[tokio::test]
async fn migration_0052_checks_the_subgraph_columns() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(51, &db.pool)
        .await
        .expect("apply 0001 through 0051");
    let pool = &db.pool;
    let user = insert_user(pool, "mod143t1").await;
    let (project, _) = plant_project_kind(pool, user, "nodes").await;
    let parent = insert_graph(pool, project, "parent").await;
    let child = insert_graph(pool, project, "child").await;

    MIGRATOR.run_to(52, pool).await.expect("apply 0052");

    let position = std::sync::atomic::AtomicI32::new(0);
    let insert = async |split: &str,
                        fan_out: i32,
                        palette: bool,
                        graph: Option<uuid::Uuid>,
                        source: Option<&str>| {
        let at = position.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        sqlx::query(
            "INSERT INTO step_graph_phase (graph_id, position, name, output_kind, template_name, \
             split, fan_out, palette, subgraph_graph_id, subgraph_source) \
             VALUES ($1, $2, $3, 'doc', 'tpl', $4, $5, $6, $7, $8)",
        )
        .bind(parent)
        .bind(at)
        .bind(format!("node{at}"))
        .bind(split)
        .bind(fan_out)
        .bind(palette)
        .bind(graph)
        .bind(source)
        .execute(pool)
        .await
        .map(|_| ())
    };
    insert("none", 1, false, Some(child), Some("children"))
        .await
        .expect("a children subgraph node is admitted");
    insert("none", 1, false, Some(child), Some("planner"))
        .await
        .expect("a planner subgraph node is admitted");
    insert("none", 1, false, None, None)
        .await
        .expect("a plain node is admitted");

    for (split, fan_out, palette, graph, source, constraint, what) in [
        (
            "none",
            1,
            false,
            Some(child),
            Some("siblings"),
            "ck_phase_subgraph_source",
            "an unknown source",
        ),
        (
            "none",
            1,
            false,
            Some(child),
            None,
            "ck_phase_subgraph_pair",
            "a graph without a source",
        ),
        (
            "none",
            1,
            false,
            None,
            Some("children"),
            "ck_phase_subgraph_pair",
            "a source without a graph",
        ),
        (
            "compete",
            2,
            false,
            Some(child),
            Some("children"),
            "ck_phase_subgraph_split",
            "a compete subgraph node",
        ),
        (
            "divide",
            1,
            false,
            Some(child),
            Some("children"),
            "ck_phase_subgraph_split",
            "a divide subgraph node",
        ),
        (
            "none",
            1,
            true,
            Some(child),
            Some("children"),
            "ck_phase_subgraph_split",
            "a palette subgraph node",
        ),
        (
            "none",
            1,
            false,
            Some(parent),
            Some("children"),
            "ck_phase_subgraph_not_self",
            "a node naming its own graph",
        ),
        (
            "none",
            1,
            false,
            Some(uuid::Uuid::now_v7()),
            Some("children"),
            "fk_step_graph_phase_subgraph",
            "an unknown graph",
        ),
    ] {
        let err = insert(split, fan_out, palette, graph, source)
            .await
            .expect_err(what);
        assert_refused_by(err, constraint, what);
    }

    db.drop_db().await;
}

/// MOD-44 M1 T1 (plan P12): `0053_target_image_digest.sql` over a v52 schema keeps the stored
/// targets with no digest, admits `sha256:` and 64 lowercase hex on a docker row, and refuses a
/// malformed digest (`chk_target_image_digest`) and any digest on the local row
/// (`chk_target_local_no_digest`).
#[tokio::test]
async fn migration_0053_checks_the_image_digest() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(52, &db.pool)
        .await
        .expect("apply 0001 through 0052");
    let pool = &db.pool;
    let docker = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO target (id, name, kind) VALUES ($1, 'dev docker', 'docker')")
        .bind(docker)
        .execute(pool)
        .await
        .expect("plant a docker target");

    MIGRATOR.run_to(53, pool).await.expect("apply 0053");

    let digests: Vec<Option<String>> =
        sqlx::query_scalar("SELECT image_digest FROM target ORDER BY name")
            .fetch_all(pool)
            .await
            .expect("read the digests");
    assert_eq!(
        digests,
        [None, None],
        "the planted docker row and the seeded local row keep no digest"
    );

    let set = async |id: uuid::Uuid, digest: &str| {
        sqlx::query("UPDATE target SET image_digest = $2 WHERE id = $1")
            .bind(id)
            .bind(digest)
            .execute(pool)
            .await
            .map(|_| ())
    };
    let good = format!("sha256:{}", "0123456789abcdef".repeat(4));
    set(docker, &good)
        .await
        .expect("sha256: and 64 lowercase hex is admitted");

    let local = uuid::Uuid::parse_str("00000000-0000-4000-8000-000000000001").expect("a uuid");
    for (id, digest, constraint, what) in [
        (
            docker,
            format!("sha256:{}", "0123456789ABCDEF".repeat(4)),
            "chk_target_image_digest",
            "upper-case hex",
        ),
        (
            docker,
            format!("sha256:{}", "0".repeat(63)),
            "chk_target_image_digest",
            "63 hex digits",
        ),
        (
            docker,
            "0".repeat(64),
            "chk_target_image_digest",
            "hex without the sha256: prefix",
        ),
        (
            docker,
            format!("sha256:{}\n", "0".repeat(64)),
            "chk_target_image_digest",
            "a trailing newline",
        ),
        (
            local,
            good.clone(),
            "chk_target_local_no_digest",
            "a digest on the local row",
        ),
    ] {
        let err = set(id, &digest).await.expect_err(what);
        assert_refused_by(err, constraint, what);
    }

    db.drop_db().await;
}

/// MOD-131 M1 T1 (plan P9): `0057_target_probed_by.sql` over a v56 schema keeps the stored
/// targets with no prober, admits a prober beside `probed_at`, and refuses one without it
/// (`chk_target_probed_by`), one naming no box (`fk_target_probed_by`), a digest on an `ssh`
/// row (`chk_target_ssh_no_digest`) and the delete of a box a target names as its prober.
#[tokio::test]
async fn migration_0057_checks_the_prober_and_the_ssh_digest() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(56, &db.pool)
        .await
        .expect("apply 0001 through 0056");
    let pool = &db.pool;
    let ssh = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO target (id, name, kind) VALUES ($1, 'far ssh', 'ssh')")
        .bind(ssh)
        .execute(pool)
        .await
        .expect("plant an ssh target");
    let docker = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO target (id, name, kind) VALUES ($1, 'dev docker', 'docker')")
        .bind(docker)
        .execute(pool)
        .await
        .expect("plant a docker target");
    let user = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO app_user (id, name) VALUES ($1, 'prober')")
        .bind(user)
        .execute(pool)
        .await
        .expect("plant a user");
    let prober = insert_box(pool, user).await;

    MIGRATOR.run_to(57, pool).await.expect("apply 0057");

    let probers: Vec<Option<uuid::Uuid>> =
        sqlx::query_scalar("SELECT probed_by_box_id FROM target ORDER BY name")
            .fetch_all(pool)
            .await
            .expect("read the probers");
    assert_eq!(
        probers,
        [None, None, None],
        "the planted rows and the seeded local row have no prober"
    );

    let probe = async |id: uuid::Uuid, by: uuid::Uuid, at: bool| {
        sqlx::query(
            "UPDATE target SET probed_by_box_id = $2, \
                    probed_at = CASE WHEN $3 THEN now() ELSE NULL END \
              WHERE id = $1",
        )
        .bind(id)
        .bind(by)
        .bind(at)
        .execute(pool)
        .await
        .map(|_| ())
    };
    probe(ssh, prober, true)
        .await
        .expect("a prober beside probed_at is admitted");
    let digest = format!("sha256:{}", "0123456789abcdef".repeat(4));
    sqlx::query("UPDATE target SET image_digest = $2 WHERE id = $1")
        .bind(docker)
        .bind(&digest)
        .execute(pool)
        .await
        .expect("a docker row still takes a digest");

    let err = probe(docker, prober, false)
        .await
        .expect_err("a prober without probed_at");
    assert_refused_by(err, "chk_target_probed_by", "a prober without probed_at");
    let err = probe(docker, uuid::Uuid::now_v7(), true)
        .await
        .expect_err("a prober naming no box");
    assert_refused_by(err, "fk_target_probed_by", "a prober naming no box");
    let err = sqlx::query("UPDATE target SET image_digest = $2 WHERE id = $1")
        .bind(ssh)
        .bind(&digest)
        .execute(pool)
        .await
        .expect_err("a digest on an ssh row");
    assert_refused_by(err, "chk_target_ssh_no_digest", "a digest on an ssh row");
    let err = sqlx::query("DELETE FROM box WHERE id = $1")
        .bind(prober)
        .execute(pool)
        .await
        .expect_err("the delete of a target's prober");
    assert_refused_by(
        err,
        "fk_target_probed_by",
        "the delete of a target's prober",
    );

    db.drop_db().await;
}
