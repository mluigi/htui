//! The `graphs` topic of `migrations`.

use super::*;

/// Inserts an `open` item of `kind` in `project` and queues it on `box_id`; answers the item id.
async fn queue_new_item(
    pool: &sqlx::PgPool,
    (project, kind): (uuid::Uuid, uuid::Uuid),
    box_id: uuid::Uuid,
    user: uuid::Uuid,
) -> uuid::Uuid {
    let item = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, title, status, \
         created_by) VALUES ($1, $2, $3, 'RES', 1, 'queued', 'open', $4)",
    )
    .bind(item)
    .bind(project)
    .bind(kind)
    .bind(user)
    .execute(pool)
    .await
    .expect("insert item");
    sqlx::query(
        "INSERT INTO queue_entry (item_id, box_id, queued_at, queued_by) \
         VALUES ($1, $2, now(), $3)",
    )
    .bind(item)
    .bind(box_id)
    .bind(user)
    .execute(pool)
    .await
    .expect("queue the item");
    item
}

/// `run.workspace_id` of `run`.
async fn run_workspace(pool: &sqlx::PgPool, run: uuid::Uuid) -> Option<uuid::Uuid> {
    sqlx::query_scalar("SELECT workspace_id FROM run WHERE id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
        .expect("read run.workspace_id")
}

/// `queue_entry.workspace_id` of the entry queuing `item`.
async fn entry_workspace(pool: &sqlx::PgPool, item: uuid::Uuid) -> Option<uuid::Uuid> {
    sqlx::query_scalar("SELECT workspace_id FROM queue_entry WHERE item_id = $1")
        .bind(item)
        .fetch_one(pool)
        .await
        .expect("read queue_entry.workspace_id")
}

/// MOD-125 plan D3 (PRD Q1) and DV-6: `0019_stop_runs.sql` backfills `run.workspace_id` only
/// for a graph run whose project sits in exactly one workspace. A chat run, a run whose project
/// is in two workspaces and a run whose project is in none stay `NULL`, so no workspace stop ever
/// touches them. `queue_entry.workspace_id` follows the same one-workspace rule through its item.
///
/// Staged at v18 through [`MIGRATOR`] so the rows exist before 0019 runs, as on a real box (the
/// `migration_0018_pins_the_old_claude_row_once` staging); the plain `run` then applies 0019.
#[tokio::test]
async fn migration_0019_scopes_only_one_workspace_graph_runs() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(18, &db.pool)
        .await
        .expect("apply 0001 through 0018");
    let pool = &db.pool;
    let user = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO app_user (id, name) VALUES ($1, 'stop')")
        .bind(user)
        .execute(pool)
        .await
        .expect("insert app_user");
    let box_id = insert_box(pool, user).await;

    let only = insert_workspace(pool, user, "only").await;
    let other = insert_workspace(pool, user, "other").await;
    let one = plant_project_kind(pool, user, "in-one").await;
    let two = plant_project_kind(pool, user, "in-two").await;
    let none = plant_project_kind(pool, user, "in-none").await;
    link_project(pool, only, one.0).await;
    link_project(pool, only, two.0).await;
    link_project(pool, other, two.0).await;

    let one_graph = insert_run(pool, one.0, "graph", "running", box_id, user).await;
    let one_chat = insert_run(pool, one.0, "chat", "running", box_id, user).await;
    let two_graph = insert_run(pool, two.0, "graph", "queued", box_id, user).await;
    let none_graph = insert_run(pool, none.0, "graph", "done", box_id, user).await;
    let one_item = queue_new_item(pool, one, box_id, user).await;
    let two_item = queue_new_item(pool, two, box_id, user).await;

    MIGRATOR.run(pool).await.expect("apply 0019");

    assert_eq!(
        run_workspace(pool, one_graph).await,
        Some(only),
        "a graph run whose project is in exactly one workspace is scoped to it"
    );
    assert_eq!(
        run_workspace(pool, one_chat).await,
        None,
        "a chat run stays unscoped: a chat is driven by the person typing in it"
    );
    assert_eq!(
        run_workspace(pool, two_graph).await,
        None,
        "a graph run whose project is in two workspaces stays unscoped"
    );
    assert_eq!(
        run_workspace(pool, none_graph).await,
        None,
        "a graph run whose project is in no workspace stays unscoped"
    );
    assert_eq!(
        entry_workspace(pool, one_item).await,
        Some(only),
        "DV-6: an entry whose item's project is in exactly one workspace is scoped to it"
    );
    assert_eq!(
        entry_workspace(pool, two_item).await,
        None,
        "DV-6: an entry whose item's project is in two workspaces stays unscoped"
    );

    db.drop_db().await;
}

/// MOD-125 plan D1, D4: after 0019 a run and a step can be `stopped` (the two status CHECKs keep
/// their Postgres-given names), an unknown status is still refused, and `workspace_stop.mode`
/// admits only `graceful` and `forced` (`23514`, `chk_workspace_stop_mode`).
#[tokio::test]
async fn migration_0019_admits_stopped_and_refuses_an_unknown_stop_mode() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let box_id = db.store.this_box().as_uuid();
    let (project, _) = plant_project_kind(pool, user, "stop").await;
    let workspace = insert_workspace(pool, user, "stop").await;
    let run = insert_run(pool, project, "graph", "running", box_id, user).await;
    sqlx::query(
        "INSERT INTO run_step (run_id, position, phase_name, status) \
         VALUES ($1, 0, 'build', 'running')",
    )
    .bind(run)
    .execute(pool)
    .await
    .expect("insert a running step");

    let stopped = sqlx::query("UPDATE run SET status = 'stopped' WHERE id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect("a run can be stopped");
    assert_eq!(stopped.rows_affected(), 1);
    let stopped = sqlx::query("UPDATE run_step SET status = 'stopped' WHERE run_id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect("a step can be stopped");
    assert_eq!(stopped.rows_affected(), 1);

    let err = sqlx::query("UPDATE run SET status = 'paused' WHERE id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect_err("a run status outside the list is refused");
    assert_refused_by(err, "run_status_check", "run.status = 'paused'");
    let err = sqlx::query("UPDATE run_step SET status = 'paused' WHERE run_id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect_err("a step status outside the list is refused");
    assert_refused_by(err, "run_step_status_check", "run_step.status = 'paused'");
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
        "run's status CHECK lists RunStatus::ALL in order, `stopped` after `awaiting_approval` \
         (`waiting` since MOD-143's 0052)"
    );

    let stop = |mode: &'static str| {
        sqlx::query(
            "INSERT INTO workspace_stop (workspace_id, mode, requested_by, requested_at) \
             VALUES ($1, $2, $3, now()) \
             ON CONFLICT (workspace_id) DO UPDATE SET mode = EXCLUDED.mode",
        )
        .bind(workspace)
        .bind(mode)
        .bind(user)
        .execute(pool)
    };
    let err = stop("paused")
        .await
        .expect_err("a stop mode outside graceful and forced is refused");
    assert_eq!(
        err.as_database_error()
            .and_then(|error| error.code())
            .as_deref(),
        Some("23514"),
        "refused by a CHECK: {err}"
    );
    assert_refused_by(
        err,
        "chk_workspace_stop_mode",
        "workspace_stop.mode = 'paused'",
    );
    for mode in ["graceful", "forced"] {
        stop(mode)
            .await
            .unwrap_or_else(|err| panic!("a `{mode}` stop is admitted: {err}"));
    }
    assert_eq!(common::count(pool, "workspace_stop").await, 1);

    db.drop_db().await;
}

/// MOD-125 plan D3, D4: deleting a workspace leaves its runs and queue entries unscoped
/// (`ON DELETE SET NULL`) and takes its stop row with it (`ON DELETE CASCADE`); the run and the
/// entry themselves survive.
#[tokio::test]
async fn migration_0019_a_deleted_workspace_unscopes_its_runs_and_drops_its_stop() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let box_id = db.store.this_box().as_uuid();
    let project = plant_project_kind(pool, user, "gone").await;
    let workspace = insert_workspace(pool, user, "gone").await;
    let run = insert_run(pool, project.0, "graph", "stopped", box_id, user).await;
    let item = queue_new_item(pool, project, box_id, user).await;
    sqlx::query("UPDATE run SET workspace_id = $2 WHERE id = $1")
        .bind(run)
        .bind(workspace)
        .execute(pool)
        .await
        .expect("scope the run");
    sqlx::query("UPDATE queue_entry SET workspace_id = $2 WHERE item_id = $1")
        .bind(item)
        .bind(workspace)
        .execute(pool)
        .await
        .expect("scope the entry");
    sqlx::query(
        "INSERT INTO workspace_stop (workspace_id, mode, requested_by, requested_at) \
         VALUES ($1, 'forced', $2, now())",
    )
    .bind(workspace)
    .bind(user)
    .execute(pool)
    .await
    .expect("stop the workspace");

    let err = sqlx::query("UPDATE run SET workspace_id = $2 WHERE id = $1")
        .bind(run)
        .bind(uuid::Uuid::now_v7())
        .execute(pool)
        .await
        .expect_err("an unknown workspace is refused");
    assert_refused_by(err, "fk_run_workspace", "an unknown run.workspace_id");
    let err = sqlx::query("UPDATE queue_entry SET workspace_id = $2 WHERE item_id = $1")
        .bind(item)
        .bind(uuid::Uuid::now_v7())
        .execute(pool)
        .await
        .expect_err("an unknown workspace is refused");
    assert_refused_by(
        err,
        "fk_queue_entry_workspace",
        "an unknown queue_entry.workspace_id",
    );

    sqlx::query("DELETE FROM workspace WHERE id = $1")
        .bind(workspace)
        .execute(pool)
        .await
        .expect("a stopped workspace with scoped runs deletes");
    assert_eq!(run_workspace(pool, run).await, None, "the run is unscoped");
    assert_eq!(
        entry_workspace(pool, item).await,
        None,
        "the entry is unscoped"
    );
    assert_eq!(
        common::count(pool, "workspace_stop").await,
        0,
        "the stop row went with its workspace"
    );

    db.drop_db().await;
}

/// MOD-137 plan D9 (blueprint F4, T1.3): `0020_step_graph_v2.sql` writes today's implied topology
/// as data. Per graph, a `next` edge between each pair of phases adjacent in position order (gaps
/// included); for each `review`, a `changes_requested` edge to the greatest earlier `implement`,
/// else to the phase just before it in position order, bounded by the target's `retry_limit`.
///
/// Staged at v19 through [`MIGRATOR`] (the `migration_0019_*` staging): the five seeded kinds'
/// graphs are raw-inserted from [`htui_core::seed::KINDS`] through `seed::phase_row`, with
/// `implement` and `fix` at `retry_limit 3` so a bound is told apart from the default 1, beside
/// `gappy` (the implement rule beats "previous"), `gap-no-implement` (previous in order, not
/// `position - 1`) and `solo` (a lone review has no target). The plain `run` then applies 0020.
#[tokio::test]
async fn migration_0020_backfills_next_and_review_edges() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(19, &db.pool)
        .await
        .expect("apply 0001 through 0019");
    let pool = &db.pool;
    let user = insert_user(pool, "graph").await;
    let project = insert_project(pool, user, "graphs").await;

    for kind in &htui_core::seed::KINDS {
        let graph = insert_graph(pool, project, kind.name).await;
        for (position, phase) in kind.phases.iter().enumerate() {
            let mut row = htui_core::seed::phase_row(
                htui_core::model::PhaseId::new(),
                htui_core::model::StepGraphId::from_uuid(graph),
                i32::try_from(position).expect("a seeded position fits i32"),
                phase,
                at_2026(),
            );
            if matches!(phase.name, "implement" | "fix") {
                row.retry_limit = 3;
            }
            insert_phase_row(pool, &row).await;
        }
    }
    let gappy = insert_graph(pool, project, "gappy").await;
    insert_phase(pool, gappy, 0, "implement", 1, 4).await;
    insert_phase(pool, gappy, 5, "docs", 1, 1).await;
    insert_phase(pool, gappy, 9, "review", 1, 1).await;
    let gap = insert_graph(pool, project, "gap-no-implement").await;
    insert_phase(pool, gap, 0, "draft", 1, 2).await;
    insert_phase(pool, gap, 4, "review", 1, 1).await;
    let solo = insert_graph(pool, project, "solo").await;
    insert_phase(pool, solo, 0, "review", 1, 1).await;

    MIGRATOR.run(pool).await.expect("apply 0020");

    let edge = |graph: &str, from: &str, to: &str, kind: &str, limit: Option<i32>| {
        (
            graph.to_owned(),
            from.to_owned(),
            to.to_owned(),
            kind.to_owned(),
            limit,
        )
    };
    let next = "next";
    let loops = "changes_requested";
    assert_eq!(
        edge_names(pool).await,
        vec![
            edge("analysis", "research", "verdict", next, None),
            edge("bug", "reproduce", "fix", next, None),
            edge("bug", "fix", "review", next, None),
            edge("bug", "review", "fix", loops, Some(3)),
            edge("feature", "prd", "plan", next, None),
            edge("feature", "plan", "implement", next, None),
            edge("feature", "implement", "review", next, None),
            edge("feature", "review", "implement", loops, Some(3)),
            edge("gap-no-implement", "draft", "review", next, None),
            edge("gap-no-implement", "review", "draft", loops, Some(2)),
            edge("gappy", "implement", "docs", next, None),
            edge("gappy", "docs", "review", next, None),
            edge("gappy", "review", "implement", loops, Some(4)),
            edge("refactor", "plan", "implement", next, None),
            edge("refactor", "implement", "review", next, None),
            edge("refactor", "review", "implement", loops, Some(3)),
            edge("tooling", "plan", "implement", next, None),
            edge("tooling", "implement", "review", next, None),
            edge("tooling", "review", "implement", loops, Some(3)),
        ],
        "n - 1 next edges per graph in position order; review loops to the greatest earlier \
         implement, else the previous phase in order, bounded by the target's retry_limit; \
         analysis and solo have no loop edge"
    );
    let predicates: i64 =
        sqlx::query_scalar("SELECT count(*) FROM step_graph_edge WHERE predicate IS NOT NULL")
            .fetch_one(pool)
            .await
            .expect("count predicates");
    assert_eq!(predicates, 0, "no backfilled edge carries a predicate");
    let stray: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM step_graph_edge e JOIN step_graph_phase f ON f.id = e.from_phase_id \
         JOIN step_graph_phase t ON t.id = e.to_phase_id \
         WHERE f.graph_id <> e.graph_id OR t.graph_id <> e.graph_id",
    )
    .fetch_one(pool)
    .await
    .expect("count cross-graph edges");
    assert_eq!(stray, 0, "every backfilled edge stays inside its graph");
    let revisions: Vec<i64> = sqlx::query_scalar("SELECT DISTINCT revision FROM step_graph")
        .fetch_all(pool)
        .await
        .expect("read revisions");
    assert_eq!(
        revisions,
        vec![0],
        "every existing graph starts at revision 0"
    );

    db.drop_db().await;
}

/// MOD-146 plan D1, D4 (ANA-35 §7.4): a project that existed before 0021 takes `project.type`'s
/// default, `software`, and the column is `TEXT NOT NULL DEFAULT 'software'`.
///
/// Staged at v20 through [`MIGRATOR`] so the project exists before 0021 runs, as on a real box
/// (the 0019 staging above); the plain `run` then applies 0021.
#[tokio::test]
async fn migration_0021_types_an_existing_project_software() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(20, &db.pool)
        .await
        .expect("apply 0001 through 0020");
    let pool = &db.pool;
    let user = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO app_user (id, name) VALUES ($1, 'typed')")
        .bind(user)
        .execute(pool)
        .await
        .expect("insert app_user");
    let (project, _) = plant_project_kind(pool, user, "before").await;

    MIGRATOR.run(pool).await.expect("apply 0021");

    let project_type: String = sqlx::query_scalar("SELECT type FROM project WHERE id = $1")
        .bind(project)
        .fetch_one(pool)
        .await
        .expect("read project.type");
    assert_eq!(
        project_type, "software",
        "a project from before 0021 is software"
    );
    let column: (String, String, Option<String>) = sqlx::query_as(
        "SELECT data_type::text, is_nullable::text, column_default::text \
         FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = 'project' AND column_name = 'type'",
    )
    .fetch_one(pool)
    .await
    .expect("read project.type's column");
    assert_eq!(
        column,
        (
            "text".to_owned(),
            "NO".to_owned(),
            Some("'software'::text".to_owned())
        ),
        "project.type is TEXT NOT NULL DEFAULT 'software'"
    );

    db.drop_db().await;
}

/// MOD-137 plan D9 (blueprint §T3.6): the SQL backfill and [`htui_core::seed::default_edges`]
/// are one rule in two places, pinned equal. Staged at v19: the five seeded kinds' graphs (with
/// `implement` and `fix` at `retry_limit 3`), `gappy` and `gap-no-implement`, raw-inserted; then
/// 0020 runs. Per graph, the backfilled `(from, to, kind, loop_limit)` set equals what
/// `default_edges` derives from the same phase rows (ids aside: the backfill mints v4 ids).
#[tokio::test]
async fn migration_0020_backfill_equals_default_edges() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(19, &db.pool)
        .await
        .expect("apply 0001 through 0019");
    let pool = &db.pool;
    let user = insert_user(pool, "graph").await;
    let project = insert_project(pool, user, "graphs").await;

    let mut graphs = Vec::new();
    for kind in &htui_core::seed::KINDS {
        let graph = insert_graph(pool, project, kind.name).await;
        graphs.push(graph);
        for (position, phase) in kind.phases.iter().enumerate() {
            let mut row = htui_core::seed::phase_row(
                htui_core::model::PhaseId::new(),
                htui_core::model::StepGraphId::from_uuid(graph),
                i32::try_from(position).expect("a seeded position fits i32"),
                phase,
                at_2026(),
            );
            if matches!(phase.name, "implement" | "fix") {
                row.retry_limit = 3;
            }
            insert_phase_row(pool, &row).await;
        }
    }
    let gappy = insert_graph(pool, project, "gappy").await;
    insert_phase(pool, gappy, 0, "implement", 1, 4).await;
    insert_phase(pool, gappy, 5, "docs", 1, 1).await;
    insert_phase(pool, gappy, 9, "review", 1, 1).await;
    let gap = insert_graph(pool, project, "gap-no-implement").await;
    insert_phase(pool, gap, 0, "draft", 1, 2).await;
    insert_phase(pool, gap, 4, "review", 1, 1).await;
    graphs.extend([gappy, gap]);

    MIGRATOR.run(pool).await.expect("apply 0020");

    let mut total = 0;
    for graph in graphs {
        let rows: Vec<(uuid::Uuid, i32, String, i32)> = sqlx::query_as(
            "SELECT id, position, name, retry_limit FROM step_graph_phase WHERE graph_id = $1",
        )
        .bind(graph)
        .fetch_all(pool)
        .await
        .expect("read the graph's phases");
        let phases: Vec<htui_core::model::StepGraphPhase> = rows
            .into_iter()
            .map(|(id, position, name, retry_limit)| {
                let seed = htui_core::seed::PhaseSeed {
                    name: "unused",
                    input_kinds: &[],
                    gate_hard: false,
                };
                let mut row = htui_core::seed::phase_row(
                    htui_core::model::PhaseId::from_uuid(id),
                    htui_core::model::StepGraphId::from_uuid(graph),
                    position,
                    &seed,
                    at_2026(),
                );
                row.name = name;
                row.retry_limit = retry_limit;
                row
            })
            .collect();
        let mut derived: Vec<(uuid::Uuid, uuid::Uuid, String, Option<i32>)> =
            htui_core::seed::default_edges(&phases, htui_core::model::EdgeId::new)
                .into_iter()
                .map(|edge| {
                    (
                        edge.from.as_uuid(),
                        edge.to.as_uuid(),
                        edge.kind.as_str().to_owned(),
                        edge.loop_limit,
                    )
                })
                .collect();
        derived.sort();
        let mut backfilled: Vec<(uuid::Uuid, uuid::Uuid, String, Option<i32>)> = sqlx::query_as(
            "SELECT from_phase_id, to_phase_id, kind, loop_limit FROM step_graph_edge \
             WHERE graph_id = $1",
        )
        .bind(graph)
        .fetch_all(pool)
        .await
        .expect("read the graph's edges");
        backfilled.sort();
        assert_eq!(
            backfilled, derived,
            "graph {graph}: the 0020 backfill is seed::default_edges"
        );
        total += derived.len();
    }
    assert_eq!(total, 19, "14 seeded + 3 gappy + 2 gap-no-implement");

    db.drop_db().await;
}

/// MOD-138 plan D8 (blueprint §T3.2): `0023_default_edges_repair.sql` re-derives every graph
/// without an `if`, `asks_you` or `fails` edge and leaves an authored graph exactly as it is,
/// edge ids included; no revision moves. Staged at v22 with the ten probe graphs; the plain
/// `run` then applies 0023. The expected rows are the blueprint's probe, verbatim, plus the two
/// palette graphs (a palette node has no edges, MOD-137 rule e).
#[tokio::test]
async fn migration_0023_repairs_drifted_graphs_and_leaves_authored_ones() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(22, &db.pool)
        .await
        .expect("apply 0001 through 0022");
    let pool = &db.pool;
    let user = insert_user(pool, "repair").await;
    let project = insert_project(pool, user, "repairs").await;
    let graphs = seed_0023_probe_graphs(pool, project).await;
    let authored_before = edge_rows(pool, graphs["authored"]).await;
    let asks_before = edge_rows(pool, graphs["asks"]).await;

    MIGRATOR.run(pool).await.expect("apply 0023");

    let edge = |graph: &str, from: &str, to: &str, kind: &str, limit: Option<i32>| {
        (
            graph.to_owned(),
            from.to_owned(),
            to.to_owned(),
            kind.to_owned(),
            limit,
        )
    };
    let (next, loops) = ("next", "changes_requested");
    assert_eq!(
        edge_names(pool).await,
        vec![
            edge("appended", "implement", "review", next, None),
            edge("appended", "review", "implement", loops, Some(2)),
            edge("appended", "review", "docs", next, None),
            edge("asks", "p", "q", next, None),
            edge("asks", "q", "p", "asks_you", None),
            edge("authored", "x", "z", next, None),
            edge("authored", "y", "z", "if", None),
            edge("authored", "z", "x", "fails", Some(1)),
            edge("feature", "prd", "plan", next, None),
            edge("feature", "plan", "implement", next, None),
            edge("feature", "implement", "review", next, None),
            edge("feature", "review", "implement", loops, Some(3)),
            edge("gappy", "implement", "docs", next, None),
            edge("gappy", "docs", "review", next, None),
            edge("gappy", "review", "implement", loops, Some(4)),
            edge("palette", "plan", "review", next, None),
            edge("palette", "review", "plan", loops, Some(2)),
            edge("renamed", "plan", "implement", next, None),
            edge("renamed", "implement", "review", next, None),
            edge("renamed", "review", "implement", loops, Some(2)),
        ],
        "the probe's 20 rows: drifted graphs re-derived, authored ones untouched, no edge on a \
         palette node, solo, palette-review and empty without edges"
    );
    assert_eq!(
        edge_rows(pool, graphs["authored"]).await,
        authored_before,
        "`authored` keeps its edges, ids included"
    );
    assert_eq!(
        edge_rows(pool, graphs["asks"]).await,
        asks_before,
        "`asks` keeps its edges, ids included"
    );
    let predicate: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT predicate FROM step_graph_edge WHERE graph_id = $1 AND kind = 'if'",
    )
    .bind(graphs["authored"])
    .fetch_one(pool)
    .await
    .expect("read the `if` predicate");
    assert_eq!(
        predicate,
        Some(serde_json::json!({"verify": "passed"})),
        "the authored predicate is kept"
    );
    let revisions: Vec<i64> = sqlx::query_scalar("SELECT DISTINCT revision FROM step_graph")
        .fetch_all(pool)
        .await
        .expect("read revisions");
    assert_eq!(revisions, vec![0], "0023 bumps no revision");

    db.drop_db().await;
}

/// MOD-137 plan D7: `0020_step_graph_v2.sql` marks a v19 phase with `fan_out > 1` `compete` and
/// every other `none`; `palette` is false and `plan_scope` plus the seven divide columns are
/// `NULL` on every existing row.
#[tokio::test]
async fn migration_0020_marks_fanned_out_phases_compete() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(19, &db.pool)
        .await
        .expect("apply 0001 through 0019");
    let pool = &db.pool;
    let user = insert_user(pool, "split").await;
    let project = insert_project(pool, user, "split").await;
    let graph = insert_graph(pool, project, "fanned").await;
    insert_phase(pool, graph, 0, "plan", 1, 1).await;
    insert_phase(pool, graph, 1, "implement", 2, 1).await;
    insert_phase(pool, graph, 2, "polish", 3, 1).await;

    MIGRATOR.run(pool).await.expect("apply 0020");

    let rows: Vec<(String, String, bool, bool)> = sqlx::query_as(
        "SELECT name, split, palette, \
                plan_scope IS NULL AND planner_persona_id IS NULL AND planner_agent_id IS NULL \
            AND planner_model IS NULL AND integrate_persona_id IS NULL \
            AND integrate_agent_id IS NULL AND integrate_model IS NULL AND max_parts IS NULL \
           FROM step_graph_phase ORDER BY position",
    )
    .fetch_all(pool)
    .await
    .expect("read the phases");
    let row = |name: &str, split: &str| (name.to_owned(), split.to_owned(), false, true);
    assert_eq!(
        rows,
        vec![
            row("plan", "none"),
            row("implement", "compete"),
            row("polish", "compete")
        ],
        "fan_out > 1 is compete, the rest none; no palette, no plan_scope, no divide columns"
    );

    db.drop_db().await;
}

/// MOD-137 plan D7 (blueprint T1.3): the new phase CHECKs refuse what they should, each by name,
/// and a `divide` node may carry its planner columns.
#[tokio::test]
async fn migration_0020_phase_checks_refuse_what_they_should() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = insert_user(pool, "checks").await;
    let project = insert_project(pool, user, "checks").await;
    let graph = insert_graph(pool, project, "checked").await;
    let phase = insert_phase(pool, graph, 0, "plan", 1, 1).await;
    let wide = insert_phase(pool, graph, 1, "implement", 1, 1).await;

    let set = |sql: &'static str, id: uuid::Uuid| {
        let pool = pool.clone();
        async move { sqlx::query(sql).bind(id).execute(&pool).await }
    };
    assert_refused(
        set(
            "UPDATE step_graph_phase SET split = 'compete' WHERE id = $1",
            phase,
        )
        .await,
        "23514",
        "ck_phase_split_fan_out",
        "compete with fan_out 1",
    );
    assert_refused(
        set(
            "UPDATE step_graph_phase SET fan_out = 2 WHERE id = $1",
            wide,
        )
        .await,
        "23514",
        "ck_phase_split_fan_out",
        "fan_out 2 left at split none",
    );
    set(
        "UPDATE step_graph_phase SET fan_out = 2, split = 'compete' WHERE id = $1",
        wide,
    )
    .await
    .expect("fan_out 2 with split compete is admitted");
    assert_refused(
        set(
            "UPDATE step_graph_phase SET split = 'spread' WHERE id = $1",
            phase,
        )
        .await,
        "23514",
        "ck_phase_split",
        "an unknown split",
    );
    assert_refused(
        set(
            "UPDATE step_graph_phase SET plan_scope = 'world' WHERE id = $1",
            phase,
        )
        .await,
        "23514",
        "ck_phase_plan_scope",
        "an unknown plan_scope",
    );
    set(
        "UPDATE step_graph_phase SET plan_scope = 'parts' WHERE id = $1",
        phase,
    )
    .await
    .expect("a known plan_scope is admitted on any node");
    assert_refused(
        set(
            "UPDATE step_graph_phase SET max_parts = 2 WHERE id = $1",
            phase,
        )
        .await,
        "23514",
        "ck_phase_divide_columns",
        "max_parts on a none node",
    );
    assert_refused(
        set(
            "UPDATE step_graph_phase SET planner_model = 'm' WHERE id = $1",
            phase,
        )
        .await,
        "23514",
        "ck_phase_divide_columns",
        "a planner column on a none node",
    );
    set(
        "UPDATE step_graph_phase SET split = 'divide', max_parts = 2, planner_model = 'm', \
         integrate_model = 'n' WHERE id = $1",
        phase,
    )
    .await
    .expect("a divide node carries its planner and integrate columns");
    assert_refused(
        set(
            "UPDATE step_graph_phase SET max_parts = 0 WHERE id = $1",
            phase,
        )
        .await,
        "23514",
        "ck_phase_max_parts",
        "max_parts 0 on a divide node",
    );
    let unknown = uuid::Uuid::now_v7();
    assert_refused(
        sqlx::query("UPDATE step_graph_phase SET planner_persona_id = $2 WHERE id = $1")
            .bind(phase)
            .bind(unknown)
            .execute(pool)
            .await,
        "23503",
        "fk_step_graph_phase_planner_persona",
        "a planner persona that names no persona",
    );
    assert_refused(
        sqlx::query("UPDATE step_graph_phase SET integrate_agent_id = $2 WHERE id = $1")
            .bind(phase)
            .bind(unknown)
            .execute(pool)
            .await,
        "23503",
        "fk_step_graph_phase_integrate_agent",
        "an integrate agent that names no agent",
    );

    db.drop_db().await;
}

/// MOD-137 plan D3, D5: at most one owner (`ck_step_graph_owner`), names unique per scope through
/// one partial index each, the same name free across the three scopes, an override only in a
/// project, `revision` 0 by default, and a workspace delete takes its graphs.
#[tokio::test]
async fn migration_0020_owner_scope_refuses_what_it_should() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = insert_user(pool, "scope").await;
    let project = insert_project(pool, user, "scoped").await;
    let workspace = insert_workspace(pool, user, "scoped").await;

    assert_refused(
        try_scoped_graph(pool, Some(project), Some(workspace), "both", false).await,
        "23514",
        "ck_step_graph_owner",
        "a graph with both owners",
    );
    let in_project = try_scoped_graph(pool, Some(project), None, "flow", false)
        .await
        .expect("a project graph");
    let in_workspace = try_scoped_graph(pool, None, Some(workspace), "flow", false)
        .await
        .expect("the same name in a workspace");
    let in_library = try_scoped_graph(pool, None, None, "flow", false)
        .await
        .expect("the same name in the library");
    assert_refused(
        try_scoped_graph(pool, Some(project), None, "flow", false).await,
        "23505",
        "uq_step_graph_project_name",
        "a duplicate name in one project",
    );
    assert_refused(
        try_scoped_graph(pool, None, Some(workspace), "flow", false).await,
        "23505",
        "uq_step_graph_workspace_name",
        "a duplicate name in one workspace",
    );
    assert_refused(
        try_scoped_graph(pool, None, None, "flow", false).await,
        "23505",
        "uq_step_graph_library_name",
        "a duplicate name in the library",
    );
    let other = insert_project(pool, user, "other").await;
    try_scoped_graph(pool, Some(other), None, "flow", false)
        .await
        .expect("the same name in another project");
    assert_refused(
        try_scoped_graph(pool, None, None, "FEAT-1-override", true).await,
        "23514",
        "ck_step_graph_override_in_project",
        "an override in the library",
    );
    assert_refused(
        try_scoped_graph(pool, None, Some(workspace), "FEAT-1-override", true).await,
        "23514",
        "ck_step_graph_override_in_project",
        "an override in a workspace",
    );
    try_scoped_graph(pool, Some(project), None, "FEAT-1-override", true)
        .await
        .expect("an override in a project");

    let revisions: Vec<i64> = sqlx::query_scalar("SELECT DISTINCT revision FROM step_graph")
        .fetch_all(pool)
        .await
        .expect("read revisions");
    assert_eq!(revisions, vec![0], "revision defaults to 0");

    sqlx::query("DELETE FROM workspace WHERE id = $1")
        .bind(workspace)
        .execute(pool)
        .await
        .expect("delete the workspace");
    let left: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM step_graph WHERE id = ANY($1) ORDER BY id")
            .bind(vec![in_project, in_workspace, in_library])
            .fetch_all(pool)
            .await
            .expect("read the graphs left");
    let mut kept = vec![in_project, in_library];
    kept.sort();
    assert_eq!(
        left, kept,
        "the workspace's graph went with it; the others stay"
    );

    db.drop_db().await;
}

/// MOD-137 plan D6, D8: an edge never points into another graph (the composite foreign keys over
/// `uq_step_graph_phase_graph_id`), every edge CHECK refuses by name, a phase delete takes its
/// edges and parts, and a graph delete takes the rest.
#[tokio::test]
async fn migration_0020_edges_stay_inside_their_graph() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = insert_user(pool, "edges").await;
    let project = insert_project(pool, user, "edges").await;
    let graph = insert_graph(pool, project, "inside").await;
    let a0 = insert_phase(pool, graph, 0, "a0", 1, 1).await;
    let a1 = insert_phase(pool, graph, 1, "a1", 1, 1).await;
    let a2 = insert_phase(pool, graph, 2, "a2", 1, 1).await;
    let elsewhere = insert_graph(pool, project, "elsewhere").await;
    let b0 = insert_phase(pool, elsewhere, 0, "b0", 1, 1).await;

    assert_refused(
        try_edge(pool, graph, a0, b0, "next", None, None).await,
        "23503",
        "fk_step_graph_edge_to",
        "an edge into another graph",
    );
    assert_refused(
        try_edge(pool, graph, b0, a0, "next", None, None).await,
        "23503",
        "fk_step_graph_edge_from",
        "an edge out of another graph",
    );
    assert_refused(
        try_edge(pool, graph, a0, a1, "jump", None, None).await,
        "23514",
        "ck_step_graph_edge_kind",
        "an unknown edge kind",
    );
    assert_refused(
        try_edge(pool, graph, a0, a1, "if", None, None).await,
        "23514",
        "ck_step_graph_edge_predicate",
        "an if edge without a predicate",
    );
    assert_refused(
        try_edge(
            pool,
            graph,
            a0,
            a1,
            "next",
            Some(json!({"field": "x"})),
            None,
        )
        .await,
        "23514",
        "ck_step_graph_edge_predicate",
        "a next edge with a predicate",
    );
    assert_refused(
        try_edge(pool, graph, a0, a1, "next", None, Some(-1)).await,
        "23514",
        "ck_step_graph_edge_loop_limit",
        "a negative loop_limit",
    );
    for kind in ["changes_requested", "fails"] {
        assert_refused(
            try_edge(pool, graph, a1, a0, kind, None, None).await,
            "23514",
            "ck_step_graph_edge_loop_limit_required",
            &format!("a {kind} edge without a loop_limit"),
        );
    }
    assert_refused(
        try_edge(pool, graph, a0, a0, "next", None, None).await,
        "23514",
        "ck_step_graph_edge_not_self",
        "an edge from a phase to itself",
    );

    try_edge(pool, graph, a0, a1, "next", None, None)
        .await
        .expect("a next edge");
    try_edge(pool, graph, a1, a2, "if", Some(json!({"field": "x"})), None)
        .await
        .expect("an if edge with a predicate");
    try_edge(pool, graph, a2, a0, "asks_you", None, None)
        .await
        .expect("an asks_you edge needs no loop_limit");
    try_edge(pool, graph, a2, a1, "fails", None, Some(0))
        .await
        .expect("a fails edge with loop_limit 0");
    assert_refused(
        try_edge(pool, graph, a0, a1, "next", None, None).await,
        "23505",
        "uq_step_graph_edge",
        "a duplicate edge",
    );
    try_edge(pool, graph, a0, a1, "asks_you", None, None)
        .await
        .expect("the same pair under another kind");

    let part = |phase: uuid::Uuid, position: i32, key: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO phase_part (phase_id, position, key, title) VALUES ($1, $2, $3, $3)",
            )
            .bind(phase)
            .bind(position)
            .bind(key)
            .execute(&pool)
            .await
        }
    };
    part(a1, 0, "ui").await.expect("a part");
    part(a2, 0, "ui")
        .await
        .expect("the same key on another phase");
    assert_refused(
        part(a1, 1, "ui").await,
        "23505",
        "uq_phase_part_key",
        "a duplicate part key in one phase",
    );
    assert_refused(
        part(a1, 0, "api").await,
        "23505",
        "pk_phase_part",
        "a duplicate part position in one phase",
    );
    let defaults: (String, Vec<String>, Option<String>) =
        sqlx::query_as("SELECT brief, owned_paths, acceptance FROM phase_part WHERE phase_id = $1")
            .bind(a1)
            .fetch_one(pool)
            .await
            .expect("read the part");
    assert_eq!(
        defaults,
        (String::new(), Vec::new(), None),
        "a part defaults to an empty brief, no owned paths and no acceptance"
    );

    let count_in = |sql: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(sql)
                .bind(graph)
                .fetch_one(&pool)
                .await
                .expect("count")
        }
    };
    let edges_sql = "SELECT count(*) FROM step_graph_edge WHERE graph_id = $1";
    assert_eq!(count_in(edges_sql).await, 5, "five edges stand");

    sqlx::query("DELETE FROM step_graph_phase WHERE id = $1")
        .bind(a1)
        .execute(pool)
        .await
        .expect("delete a1");
    assert_eq!(
        edge_names(pool).await,
        vec![(
            "inside".to_owned(),
            "a2".to_owned(),
            "a0".to_owned(),
            "asks_you".to_owned(),
            None
        )],
        "deleting a1 takes every edge from or to it"
    );
    let parts: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT phase_id FROM phase_part")
        .fetch_all(pool)
        .await
        .expect("read the parts");
    assert_eq!(parts, vec![a2], "deleting a1 takes its part");

    sqlx::query("DELETE FROM step_graph WHERE id = $1")
        .bind(graph)
        .execute(pool)
        .await
        .expect("delete the graph");
    assert_eq!(
        common::count(pool, "step_graph_edge").await,
        0,
        "the graph took its edges"
    );
    assert_eq!(
        common::count(pool, "phase_part").await,
        0,
        "the graph took its parts"
    );

    db.drop_db().await;
}

/// MOD-146 plan D3: the six rows 0021 inserts are `htui_core::seed::PROJECT_TYPES` verbatim, in
/// slug byte order, each a built-in with no recipe, version 1 and no author.
#[tokio::test]
async fn migration_0021_seeds_the_six_builtin_types_verbatim() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    type Row = (String, String, String, bool, bool, bool, bool, i32, bool);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT slug, name, description, coding, builtin, selectable, seed IS NULL, \
                seed_version, created_by IS NULL \
           FROM project_type ORDER BY slug COLLATE \"C\"",
    )
    .fetch_all(&db.pool)
    .await
    .expect("read project_type");
    let expected: Vec<Row> = htui_core::seed::PROJECT_TYPES
        .iter()
        .map(|builtin| {
            (
                builtin.slug.to_owned(),
                builtin.name.to_owned(),
                builtin.description.to_owned(),
                builtin.coding,
                true,
                builtin.selectable,
                true,
                1,
                true,
            )
        })
        .collect();
    assert_eq!(
        rows, expected,
        "0021's rows are seed::PROJECT_TYPES byte for byte"
    );

    db.drop_db().await;
}

/// MOD-146 plan D1, D7 (blueprint F-7): `fk_project_type` refuses an unknown `project.type`,
/// `chk_project_type_slug` a slug outside `^[a-z][a-z0-9-]{0,31}$`, and `chk_project_type_seed`
/// a user type without a recipe. A user type with one is admitted, and a project can take it.
#[tokio::test]
async fn migration_0021_refuses_an_unknown_type_a_bad_slug_and_a_recipeless_user_type() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let (project, _) = plant_project_kind(pool, user, "typed").await;

    let err = sqlx::query("UPDATE project SET type = 'nope' WHERE id = $1")
        .bind(project)
        .execute(pool)
        .await
        .expect_err("an unknown type is refused");
    assert_eq!(
        err.as_database_error()
            .and_then(|error| error.code())
            .as_deref(),
        Some("23503"),
        "refused by a foreign key: {err}"
    );
    assert_refused_by(err, "fk_project_type", "project.type = 'nope'");

    for slug in ["Bad", "9lives"] {
        let err =
            sqlx::query("INSERT INTO project_type (slug, name, builtin) VALUES ($1, 'Bad', true)")
                .bind(slug)
                .execute(pool)
                .await
                .expect_err("a slug outside the CHECK is refused");
        assert_refused_by(
            err,
            "chk_project_type_slug",
            &format!("project_type.slug = '{slug}'"),
        );
    }

    let err = sqlx::query("INSERT INTO project_type (slug, name) VALUES ('recipeless', 'R')")
        .execute(pool)
        .await
        .expect_err("a user type without a recipe is refused");
    assert_refused_by(err, "chk_project_type_seed", "a user type with no seed");

    sqlx::query("INSERT INTO project_type (slug, name, seed) VALUES ('custom', 'Custom', '{}')")
        .execute(pool)
        .await
        .expect("a user type with a recipe is admitted");
    sqlx::query("UPDATE project SET type = 'custom' WHERE id = $1")
        .bind(project)
        .execute(pool)
        .await
        .expect("a project can take a known type");

    db.drop_db().await;
}

/// MOD-137 plan D10: the position and name uniques of `step_graph_phase` are re-created
/// `DEFERRABLE INITIALLY IMMEDIATE` under `uq_` names (the 0001 ones are gone, and so is
/// `step_graph_project_id_name_key`), so one transaction can swap two phases' positions and names
/// under `SET CONSTRAINTS ... DEFERRED`; outside that, and at `SET CONSTRAINTS ALL IMMEDIATE`, a
/// clash is still refused. `uq_step_graph_phase_graph_id`, the edges' key, is not deferrable.
#[tokio::test]
async fn migration_0020_phase_uniques_are_deferrable() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let constraints: Vec<(String, bool, bool)> = sqlx::query_as(
        "SELECT conname::text, condeferrable, condeferred FROM pg_constraint \
          WHERE conrelid IN ('step_graph'::regclass, 'step_graph_phase'::regclass) \
            AND contype = 'u' ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .expect("read pg_constraint");
    assert_eq!(
        constraints,
        vec![
            ("uq_step_graph_phase_graph_id".to_owned(), false, false),
            ("uq_step_graph_phase_name".to_owned(), true, false),
            ("uq_step_graph_phase_position".to_owned(), true, false),
        ],
        "the two uniques are deferrable but immediate by default, the edges' key is not \
         deferrable, and 0001's three unnamed uniques are gone"
    );
    let indexes: BTreeSet<String> = sqlx::query_scalar(
        "SELECT indexname::text FROM pg_indexes WHERE schemaname = 'public' \
         AND tablename IN ('step_graph', 'step_graph_phase', 'step_graph_edge', 'phase_part')",
    )
    .fetch_all(pool)
    .await
    .expect("read pg_indexes")
    .into_iter()
    .collect();
    for name in [
        "uq_step_graph_project_name",
        "uq_step_graph_workspace_name",
        "uq_step_graph_library_name",
        "idx_step_graph_phase_planner_persona",
        "idx_step_graph_phase_integrate_persona",
        "idx_step_graph_edge_graph",
        "idx_step_graph_edge_to",
        "idx_phase_part_persona",
    ] {
        assert!(
            indexes.contains(name),
            "0020 creates `{name}`, got {indexes:?}"
        );
    }

    let user = insert_user(pool, "swap").await;
    let project = insert_project(pool, user, "swap").await;
    let graph = insert_graph(pool, project, "swapped").await;
    let first = insert_phase(pool, graph, 0, "plan", 1, 1).await;
    let second = insert_phase(pool, graph, 1, "implement", 1, 1).await;
    let move_to = "UPDATE step_graph_phase SET position = $2, name = $3 WHERE id = $1";

    assert_refused(
        sqlx::query("UPDATE step_graph_phase SET position = 1 WHERE id = $1")
            .bind(first)
            .execute(pool)
            .await,
        "23505",
        "uq_step_graph_phase_position",
        "a position clash outside a deferred transaction",
    );

    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("SET CONSTRAINTS uq_step_graph_phase_position, uq_step_graph_phase_name DEFERRED")
        .execute(&mut *tx)
        .await
        .expect("defer the two uniques");
    for (id, position, name) in [(first, 1, "implement"), (second, 0, "plan")] {
        sqlx::query(move_to)
            .bind(id)
            .bind(position)
            .bind(name)
            .execute(&mut *tx)
            .await
            .expect("move a phase while deferred");
    }
    tx.commit().await.expect("the swap commits");
    let order: Vec<(uuid::Uuid, String)> = sqlx::query_as(
        "SELECT id, name FROM step_graph_phase WHERE graph_id = $1 ORDER BY position",
    )
    .bind(graph)
    .fetch_all(pool)
    .await
    .expect("read the order");
    assert_eq!(
        order,
        vec![(second, "plan".to_owned()), (first, "implement".to_owned())],
        "positions and names swapped in one transaction"
    );

    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("SET CONSTRAINTS uq_step_graph_phase_position, uq_step_graph_phase_name DEFERRED")
        .execute(&mut *tx)
        .await
        .expect("defer the two uniques");
    sqlx::query("UPDATE step_graph_phase SET position = 0 WHERE id = $1")
        .bind(first)
        .execute(&mut *tx)
        .await
        .expect("a clash waits while deferred");
    assert_refused(
        sqlx::query("SET CONSTRAINTS ALL IMMEDIATE")
            .execute(&mut *tx)
            .await,
        "23505",
        "uq_step_graph_phase_position",
        "a real clash, forced at SET CONSTRAINTS ALL IMMEDIATE",
    );
    tx.rollback().await.expect("roll back");

    db.drop_db().await;
}

/// MOD-137 plan D10, repair: a deferrable unique (even `INITIALLY IMMEDIATE`) is checked by an
/// `AFTER ROW` `Unique_ConstraintTrigger_*`, and triggers fire in name order, so every
/// `RI_ConstraintTrigger_c_*` foreign-key check runs first. Before 0020 a phase write that both
/// clashed on position or name and named an unknown persona was refused by the unique; from 0020
/// on the database refuses it by `fk_step_graph_phase_persona`. The schema therefore no longer
/// carries MOD-26 D5's order (the clash before the persona): `PgStore`'s phase writers must decide
/// the clash themselves before the write (MOD-137 blueprint §T2.2). This test pins the database
/// order those writers cannot lean on.
#[tokio::test]
async fn migration_0020_deferrable_uniques_report_after_foreign_keys() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = insert_user(pool, "order").await;
    let project = insert_project(pool, user, "order").await;
    let graph = insert_graph(pool, project, "ordered").await;
    insert_phase(pool, graph, 0, "plan", 1, 1).await;
    let other = insert_phase(pool, graph, 1, "implement", 1, 1).await;
    let unknown = uuid::Uuid::now_v7();
    let insert = "INSERT INTO step_graph_phase (graph_id, position, name, output_kind, \
                  template_name, persona_id) VALUES ($1, $2, $3, 'doc', 'tpl', $4)";

    for (position, name, what) in [(0, "cut", "a taken position"), (9, "plan", "a taken name")] {
        assert_refused(
            sqlx::query(insert)
                .bind(graph)
                .bind(position)
                .bind(name)
                .bind(None::<uuid::Uuid>)
                .execute(pool)
                .await,
            "23505",
            if position == 0 {
                "uq_step_graph_phase_position"
            } else {
                "uq_step_graph_phase_name"
            },
            &format!("an insert with {what}"),
        );
        assert_refused(
            sqlx::query(insert)
                .bind(graph)
                .bind(position)
                .bind(name)
                .bind(unknown)
                .execute(pool)
                .await,
            "23503",
            "fk_step_graph_phase_persona",
            &format!("an insert with {what} naming no persona (the foreign key first)"),
        );
    }
    for (update, what) in [
        (
            "UPDATE step_graph_phase SET position = 0, persona_id = $2 WHERE id = $1",
            "a taken position",
        ),
        (
            "UPDATE step_graph_phase SET name = 'plan', persona_id = $2 WHERE id = $1",
            "a taken name",
        ),
    ] {
        assert_refused(
            sqlx::query(update)
                .bind(other)
                .bind(unknown)
                .execute(pool)
                .await,
            "23503",
            "fk_step_graph_phase_persona",
            &format!("an update to {what} naming no persona (the foreign key first)"),
        );
    }
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM step_graph_phase WHERE graph_id = $1")
        .bind(graph)
        .fetch_one(pool)
        .await
        .expect("count the phases");
    assert_eq!(rows, 2, "nothing was written");

    db.drop_db().await;
}

/// MOD-146 plan D1: `trg_project_type_updated_at` is 0001's `set_updated_at`, BEFORE UPDATE only
/// (0012's persona shape): an explicit INSERT stamp stands, and an UPDATE of a user-defined type
/// moves `updated_at` and leaves `created_at` alone. The item trigger's case,
/// `the_trigger_bumps_updated_at_on_update_only`, one table across.
#[tokio::test]
async fn migration_0021_bumps_a_project_types_updated_at_on_update_only() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let stamp = chrono::DateTime::parse_from_rfc3339("2020-01-01T00:00:00Z")
        .expect("a literal RFC-3339 timestamp")
        .with_timezone(&chrono::Utc);
    sqlx::query(
        "INSERT INTO project_type (slug, name, seed, created_at, updated_at) \
         VALUES ('custom', 'Custom', '{\"graph\": []}'::jsonb, $1, $1)",
    )
    .bind(stamp)
    .execute(pool)
    .await
    .expect("insert a user-defined type");
    let stamps = || async {
        sqlx::query_as::<_, (chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>)>(
            "SELECT created_at, updated_at FROM project_type WHERE slug = 'custom'",
        )
        .fetch_one(pool)
        .await
        .expect("read project_type's stamps")
    };
    assert_eq!(
        stamps().await,
        (stamp, stamp),
        "the BEFORE UPDATE trigger leaves an explicit INSERT timestamp alone"
    );

    sqlx::query("UPDATE project_type SET name = 'Renamed' WHERE slug = 'custom'")
        .execute(pool)
        .await
        .expect("update the type");
    let (created, updated) = stamps().await;
    assert_eq!(created, stamp, "an UPDATE leaves created_at alone");
    assert!(
        updated > stamp,
        "trg_project_type_updated_at moves updated_at on UPDATE: {updated}"
    );

    db.drop_db().await;
}
