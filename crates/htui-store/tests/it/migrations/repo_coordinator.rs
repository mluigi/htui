//! The `repo_coordinator` topic of `migrations`.

use super::*;

/// Plants a repo raw through the columns a v59 table has, with its id and `created_at` given so
/// the primary backfill's `(created_at, id)` order can be staged.
async fn plant_repo(
    pool: &sqlx::PgPool,
    (id, project): (uuid::Uuid, uuid::Uuid),
    name: &str,
    is_primary: bool,
    created_at: chrono::DateTime<chrono::Utc>,
) {
    sqlx::query(
        "INSERT INTO repo (id, project_id, name, is_primary, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $5)",
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(is_primary)
    .bind(created_at)
    .execute(pool)
    .await
    .unwrap_or_else(|err| panic!("plant repo `{name}`: {err}"));
}

/// The `(name, needs_repo)` of every phase of `graph`, in position order.
async fn needs_repo_of(pool: &sqlx::PgPool, graph: uuid::Uuid) -> Vec<(String, bool)> {
    sqlx::query_as(
        "SELECT name, needs_repo FROM step_graph_phase WHERE graph_id = $1 ORDER BY position",
    )
    .bind(graph)
    .fetch_all(pool)
    .await
    .expect("read needs_repo")
}

/// MOD-145 P1 / MOD-106: `0060_repo_kinds.sql` over a populated v59 schema. A project with live
/// repos and no primary gets its oldest `(created_at, id)` promoted; one with a primary keeps its
/// rows byte for byte (`updated_at` included); every existing repo is a live `git` repo. The
/// `needs_repo` backfill marks `reproduce`, `implement`, `fix` and `review` of a software
/// project's own graph and nothing in a `docs` project's graph, a workspace-owned graph or a
/// scope row's graph (P9).
#[tokio::test]
async fn migration_0060_backfills_the_primary_and_needs_repo() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(59, &db.pool)
        .await
        .expect("apply 0001 through 0059");
    let pool = &db.pool;
    let user = insert_user(pool, "mod145").await;

    let unled = insert_project(pool, user, "unled").await;
    let led = insert_project(pool, user, "led").await;
    let bare = insert_project(pool, user, "bare").await;
    let late = uuid::Uuid::from_u128(0x10);
    let tied_low = uuid::Uuid::from_u128(0x20);
    let tied_high = uuid::Uuid::from_u128(0x30);
    let led_old = uuid::Uuid::from_u128(0x40);
    let led_new = uuid::Uuid::from_u128(0x50);
    plant_repo(
        pool,
        (late, unled),
        "late",
        false,
        at("2026-01-01T00:00:00Z"),
    )
    .await;
    plant_repo(
        pool,
        (tied_high, unled),
        "tied-high",
        false,
        at("2025-12-31T00:00:00Z"),
    )
    .await;
    plant_repo(
        pool,
        (tied_low, unled),
        "tied-low",
        false,
        at("2025-12-31T00:00:00Z"),
    )
    .await;
    plant_repo(
        pool,
        (led_old, led),
        "old",
        false,
        at("2025-01-01T00:00:00Z"),
    )
    .await;
    plant_repo(
        pool,
        (led_new, led),
        "new",
        true,
        at("2026-01-01T00:00:00Z"),
    )
    .await;
    let led_before: Vec<(uuid::Uuid, bool, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
        "SELECT id, is_primary, updated_at FROM repo WHERE project_id = $1 ORDER BY id",
    )
    .bind(led)
    .fetch_all(pool)
    .await
    .expect("read the led project's repos");

    let phases = ["implement", "review", "reproduce", "fix", "plan"];
    let software = insert_project(pool, user, "soft").await;
    let docs = insert_project(pool, user, "docs").await;
    sqlx::query("UPDATE project SET type = 'docs' WHERE id = $1")
        .bind(docs)
        .execute(pool)
        .await
        .expect("type the docs project");
    let workspace = insert_workspace(pool, user, "ws").await;
    let scope = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO project (id, slug, name, created_by, type, owner_workspace_id) \
         VALUES ($1, '@ws', '@ws', $2, 'workspace', $3)",
    )
    .bind(scope)
    .bind(user)
    .bind(workspace)
    .execute(pool)
    .await
    .expect("plant the workspace's scope row");
    let software_graph = insert_graph(pool, software, "flow").await;
    let docs_graph = insert_graph(pool, docs, "flow").await;
    let scope_graph = insert_graph(pool, scope, "flow").await;
    let workspace_graph = try_scoped_graph(pool, None, Some(workspace), "flow", false)
        .await
        .expect("plant a workspace-owned graph");
    for graph in [software_graph, docs_graph, scope_graph, workspace_graph] {
        for (position, name) in (0..).zip(phases) {
            insert_phase(pool, graph, position, name, 1, 0).await;
        }
    }

    MIGRATOR.run_to(60, pool).await.expect("apply 0060");

    let primaries: Vec<(uuid::Uuid, bool)> =
        sqlx::query_as("SELECT id, is_primary FROM repo WHERE project_id = $1 ORDER BY id")
            .bind(unled)
            .fetch_all(pool)
            .await
            .expect("read the unled project's repos");
    assert_eq!(
        primaries,
        vec![(late, false), (tied_low, true), (tied_high, false)],
        "the oldest live repo by (created_at, id) becomes primary"
    );
    let led_after: Vec<(uuid::Uuid, bool, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
        "SELECT id, is_primary, updated_at FROM repo WHERE project_id = $1 ORDER BY id",
    )
    .bind(led)
    .fetch_all(pool)
    .await
    .expect("read the led project's repos again");
    assert_eq!(
        led_after, led_before,
        "a project with a primary is untouched"
    );
    let bare_repos: i64 = sqlx::query_scalar("SELECT count(*) FROM repo WHERE project_id = $1")
        .bind(bare)
        .fetch_one(pool)
        .await
        .expect("count the bare project's repos");
    assert_eq!(bare_repos, 0, "a project with no repos gains none");
    let kinds: Vec<(
        String,
        Option<String>,
        Option<chrono::DateTime<chrono::Utc>>,
    )> = sqlx::query_as("SELECT DISTINCT vcs, default_branch, archived_at FROM repo")
        .fetch_all(pool)
        .await
        .expect("read the repo kinds");
    assert_eq!(
        kinds,
        vec![("git".to_owned(), Some("main".to_owned()), None)],
        "every existing repo is a live git repo on its branch"
    );

    let marked = |names: &[&str]| -> Vec<(String, bool)> {
        phases
            .iter()
            .map(|name| ((*name).to_owned(), names.contains(name)))
            .collect()
    };
    assert_eq!(
        needs_repo_of(pool, software_graph).await,
        marked(&["implement", "review", "reproduce", "fix"]),
        "a software project's own graph needs a repo in its four repo phases"
    );
    for (graph, what) in [
        (docs_graph, "a docs project's graph"),
        (scope_graph, "a scope row's graph"),
        (workspace_graph, "a workspace-owned graph"),
    ] {
        assert_eq!(
            needs_repo_of(pool, graph).await,
            marked(&[]),
            "{what} is left alone"
        );
    }

    db.drop_db().await;
}

/// MOD-145 P1 / MOD-106: the rules `0060_repo_kinds.sql` adds, on a v60 schema. A second live
/// primary is refused at once (`uq_repo_primary`); a transaction that leaves live repos and no
/// primary is refused at `COMMIT` (`trg_repo_one_primary`, deferred), so a demote then promote and
/// an archive then promote commit; an archived row is never primary; the last live repo archives;
/// a folder carries no branch, no remote and no integrate other than `local`; an unknown kind is
/// refused; a name is unique among live repos only; `files_changed` is never negative; and a
/// project delete takes its repos with the trigger quiet.
#[tokio::test]
#[expect(clippy::too_many_lines, reason = "one block per rule")]
async fn migration_0060_holds_one_live_primary_and_the_repo_kinds() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(60, &db.pool)
        .await
        .expect("apply 0001 through 0060");
    let pool = &db.pool;
    let user = insert_user(pool, "mod145").await;
    let project = insert_project(pool, user, "kinds").await;
    let insert = async |name: &str, is_primary: bool| -> Result<uuid::Uuid, sqlx::Error> {
        sqlx::query_scalar(
            "INSERT INTO repo (project_id, name, is_primary) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(project)
        .bind(name)
        .bind(is_primary)
        .fetch_one(pool)
        .await
    };
    let refused = |err: &sqlx::Error, code: &str, constraint: &str, what: &str| {
        assert_eq!(
            refusal_of(err),
            (code.to_owned(), constraint.to_owned()),
            "{what}"
        );
    };

    let columns: Vec<(String, String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT table_name::text, column_name::text, data_type::text, is_nullable::text, \
                column_default::text \
           FROM information_schema.columns \
          WHERE table_schema = 'public' \
            AND (table_name, column_name) IN (('repo', 'vcs'), ('repo', 'default_branch'), \
                 ('repo', 'archived_at'), ('step_graph_phase', 'needs_repo'), \
                 ('run_step_tree', 'files_changed')) \
          ORDER BY 1, 2",
    )
    .fetch_all(pool)
    .await
    .expect("read the 0060 columns");
    let column = |table: &str, name: &str, kind: &str, nullable: &str, default: Option<&str>| {
        (
            table.to_owned(),
            name.to_owned(),
            kind.to_owned(),
            nullable.to_owned(),
            default.map(str::to_owned),
        )
    };
    assert_eq!(
        columns,
        vec![
            column(
                "repo",
                "archived_at",
                "timestamp with time zone",
                "YES",
                None
            ),
            column(
                "repo",
                "default_branch",
                "text",
                "YES",
                Some("'main'::text")
            ),
            column("repo", "vcs", "text", "NO", Some("'git'::text")),
            column("run_step_tree", "files_changed", "integer", "YES", None),
            column(
                "step_graph_phase",
                "needs_repo",
                "boolean",
                "NO",
                Some("false")
            ),
        ],
        "the columns are as P1 writes them"
    );
    let old_key: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_constraint WHERE conname = 'repo_project_id_name_key'",
    )
    .fetch_one(pool)
    .await
    .expect("look for the old name key");
    assert_eq!(old_key, 0, "repo_project_id_name_key is dropped");
    let live_name: String = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' \
            AND indexname = 'uq_repo_live_name'",
    )
    .fetch_one(pool)
    .await
    .expect("read uq_repo_live_name");
    assert_eq!(
        live_name,
        "CREATE UNIQUE INDEX uq_repo_live_name ON public.repo USING btree (project_id, name) \
         WHERE (archived_at IS NULL)"
    );
    let deferral: (bool, bool) = sqlx::query_as(
        "SELECT tgdeferrable, tginitdeferred FROM pg_trigger \
          WHERE tgname = 'trg_repo_one_primary' AND tgrelid = 'repo'::regclass",
    )
    .fetch_one(pool)
    .await
    .expect("read trg_repo_one_primary");
    assert_eq!(deferral, (true, true), "the trigger waits for COMMIT");

    let first = insert("first", true).await.expect("a first, primary repo");
    let second = insert("second", false).await.expect("a second, live repo");
    let err = insert("third", true)
        .await
        .expect_err("a second live primary is refused");
    refused(&err, "23505", "uq_repo_primary", "a second live primary");

    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("UPDATE repo SET is_primary = false WHERE id = $1")
        .bind(first)
        .execute(&mut *tx)
        .await
        .expect("the demote alone passes: the trigger is deferred");
    let err = tx
        .commit()
        .await
        .expect_err("two live repos and no primary are refused at COMMIT");
    refused(
        &err,
        "23514",
        "trg_repo_one_primary",
        "a commit that leaves no primary",
    );
    assert_eq!(
        err.as_database_error().map(|db| db.message().to_owned()),
        Some(format!(
            "project {project} has 2 live repos and 0 primaries"
        )),
        "the trigger names the project and its counts"
    );
    let primary: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM repo WHERE project_id = $1 AND is_primary")
            .bind(project)
            .fetch_one(pool)
            .await
            .expect("read the primary");
    assert_eq!(primary, first, "the refused commit changed nothing");

    let mut tx = pool.begin().await.expect("begin");
    for (id, is_primary) in [(first, false), (second, true)] {
        sqlx::query("UPDATE repo SET is_primary = $2 WHERE id = $1")
            .bind(id)
            .bind(is_primary)
            .execute(&mut *tx)
            .await
            .expect("demote, then promote");
    }
    tx.commit().await.expect("a demote then promote commits");

    let err = sqlx::query("UPDATE repo SET archived_at = now() WHERE id = $1")
        .bind(second)
        .execute(pool)
        .await
        .expect_err("archiving the primary in place is refused");
    refused(
        &err,
        "23514",
        "chk_repo_archived_not_primary",
        "an archived primary",
    );
    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("UPDATE repo SET is_primary = false, archived_at = now() WHERE id = $1")
        .bind(second)
        .execute(&mut *tx)
        .await
        .expect("archive the primary");
    sqlx::query("UPDATE repo SET is_primary = true WHERE id = $1")
        .bind(first)
        .execute(&mut *tx)
        .await
        .expect("promote its successor");
    tx.commit().await.expect("an archive then promote commits");

    let again = insert("second", false)
        .await
        .expect("an archived repo's name registers again");
    assert_ne!(again, second, "a new row");
    let err = insert("second", false)
        .await
        .expect_err("a second live repo of a name is refused");
    refused(&err, "23505", "uq_repo_live_name", "a second live name");

    let solo_project = insert_project(pool, user, "solo").await;
    let solo: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO repo (project_id, name, is_primary) VALUES ($1, 'solo', true) RETURNING id",
    )
    .bind(solo_project)
    .fetch_one(pool)
    .await
    .expect("a lone primary");
    sqlx::query("UPDATE repo SET is_primary = false, archived_at = now() WHERE id = $1")
        .bind(solo)
        .execute(pool)
        .await
        .expect("archiving the last live repo leaves the project repo-less");

    let try_repo =
        async |name: &str,
               vcs: &str,
               (branch, remote, integrate): (Option<&str>, Option<&str>, Option<&str>)|
               -> Result<uuid::Uuid, sqlx::Error> {
            sqlx::query_scalar(
                "INSERT INTO repo (project_id, name, vcs, default_branch, remote_url, integrate) \
             VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
            )
            .bind(project)
            .bind(name)
            .bind(vcs)
            .bind(branch)
            .bind(remote)
            .bind(integrate)
            .fetch_one(pool)
            .await
        };
    for (vcs, fields, constraint, what) in [
        (
            "folder",
            (Some("main"), None, None),
            "chk_repo_git_fields",
            "a folder with a branch",
        ),
        (
            "folder",
            (None, Some("git@example.invalid:f.git"), None),
            "chk_repo_git_fields",
            "a folder with a remote",
        ),
        (
            "folder",
            (None, None, Some("push")),
            "chk_repo_git_fields",
            "a folder that pushes",
        ),
        (
            "folder",
            (None, None, Some("pull_request")),
            "chk_repo_git_fields",
            "a folder that opens pull requests",
        ),
        (
            "git",
            (None, None, None),
            "chk_repo_git_fields",
            "a git repo without a branch",
        ),
        (
            "svn",
            (Some("main"), None, None),
            "chk_repo_vcs",
            "an unknown kind",
        ),
    ] {
        let err = try_repo("refused", vcs, fields).await.expect_err(what);
        refused(&err, "23514", constraint, what);
    }
    let folder = try_repo("notes", "folder", (None, None, Some("local")))
        .await
        .expect("a folder that integrates locally");
    try_repo("drafts", "folder", (None, None, None))
        .await
        .expect("a folder on the project's default");

    let box_id = insert_box(pool, user).await;
    let run = insert_run(pool, project, "graph", "done", box_id, user).await;
    let step = insert_role_step(pool, run, 0, "step", None, None)
        .await
        .expect("plant a step");
    let tree = async |files_changed: Option<i32>| -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO run_step_tree (run_step_id, repo_id, mode, path, base_ref, \
                                        files_changed) \
             VALUES ($1, $2, 'copy', '/tmp/htui-0060', 'folder:local', $3) \
             ON CONFLICT (run_step_id, repo_id) DO UPDATE SET files_changed = $3",
        )
        .bind(step)
        .bind(folder)
        .bind(files_changed)
        .execute(pool)
        .await
        .map(|_| ())
    };
    let err = tree(Some(-1))
        .await
        .expect_err("a negative count is refused");
    refused(
        &err,
        "23514",
        "chk_run_step_tree_files_changed",
        "files_changed = -1",
    );
    tree(None).await.expect("no count yet");
    tree(Some(0)).await.expect("nothing written back");
    tree(Some(3)).await.expect("three paths written back");

    // run_step_tree's repo key has no cascade (0003), so the run goes first.
    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect("delete the run and its trees");
    sqlx::query("DELETE FROM project WHERE id = $1")
        .bind(project)
        .execute(pool)
        .await
        .expect("a project delete takes its repos with the trigger quiet");
    assert_eq!(
        common::count(pool, "repo").await,
        1,
        "only the solo project's archived repo is left"
    );

    db.drop_db().await;
}

/// MOD-167 M2 S1: `0061_memory_neighbours.sql` over a v61 schema. One row per (entry, version,
/// collection): a second row of a key is refused and another version or collection is admitted;
/// the collection CHECK is `IndexedCollection::name`'s shape and refuses the legacy
/// `htui_concepts_v2`; `neighbours` must be a JSON array; the entry is a foreign key and its
/// delete takes its checks, while a neighbour's id (inside the array) carries none.
#[tokio::test]
async fn migration_0061_creates_memory_neighbour_check() {
    use serde_json::json;

    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(61, &db.pool)
        .await
        .expect("apply 0001 through 0061");
    let pool = &db.pool;
    let user = insert_user(pool, "mod167").await;
    let project = insert_project(pool, user, "neighbours").await;
    let mut conn = pool.acquire().await.expect("acquire");
    let entry = insert_memory_entry(&mut conn, project, user, "first")
        .await
        .expect("plant an entry");
    let other = insert_memory_entry(&mut conn, project, user, "second")
        .await
        .expect("plant another entry");
    drop(conn);

    let workspace = "htui_ws_0123456789abcdef0123456789abcdef";
    let insert = async |entry: uuid::Uuid,
                        version: i32,
                        collection: &str,
                        neighbours: serde_json::Value|
           -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO memory_neighbour_check (entry_id, version, collection, embedder, \
                                                 neighbours) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(entry)
        .bind(version)
        .bind(collection)
        .bind(json!({"model": "m", "dim": 3}))
        .bind(neighbours)
        .execute(pool)
        .await
        .map(|_| ())
    };
    let refused = |err: &sqlx::Error, code: &str, constraint: &str, what: &str| {
        assert_eq!(
            refusal_of(err),
            (code.to_owned(), constraint.to_owned()),
            "{what}"
        );
    };

    let gone = uuid::Uuid::now_v7();
    insert(
        entry,
        1,
        workspace,
        json!([{"entry": other, "cosine": 0.9}, {"entry": gone, "cosine": 0.5}]),
    )
    .await
    .expect("a workspace collection, with a neighbour no row holds");
    insert(entry, 1, "htui_global", json!([]))
        .await
        .expect("the global collection, nothing near");
    insert(entry, 2, workspace, json!([]))
        .await
        .expect("an older version's row stays beside the newer one's");
    assert_eq!(
        common::count(pool, "memory_neighbour_check").await,
        3,
        "one row per (entry, version, collection)"
    );
    let stamped: bool =
        sqlx::query_scalar("SELECT bool_and(checked_at <= now()) FROM memory_neighbour_check")
            .fetch_one(pool)
            .await
            .expect("read checked_at");
    assert!(stamped, "checked_at defaults to now()");

    let err = insert(entry, 1, workspace, json!([]))
        .await
        .expect_err("a second row of one key is refused");
    refused(
        &err,
        "23505",
        "memory_neighbour_check_pkey",
        "the same (entry, version, collection)",
    );
    for (collection, what) in [
        ("htui_concepts_v2", "the legacy shared collection"),
        (
            "htui_ws_0123456789abcdef0123456789abcde",
            "a short workspace id",
        ),
        (
            "htui_ws_0123456789ABCDEF0123456789ABCDEF",
            "an upper-case workspace id",
        ),
        ("htui_global_", "a suffixed global name"),
        ("", "an empty collection"),
    ] {
        let err = insert(other, 1, collection, json!([]))
            .await
            .expect_err(what);
        refused(&err, "23514", "chk_memory_neighbour_check_collection", what);
    }
    for (neighbours, what) in [
        (json!({"entry": other, "cosine": 0.9}), "an object"),
        (json!("none"), "a string"),
        (json!(3), "a number"),
        (serde_json::Value::Null, "a JSON null"),
    ] {
        let err = insert(other, 1, workspace, neighbours)
            .await
            .expect_err(what);
        refused(&err, "23514", "chk_memory_neighbour_check_neighbours", what);
    }
    let err = insert(uuid::Uuid::now_v7(), 1, workspace, json!([]))
        .await
        .expect_err("a check of an entry no row holds is refused");
    refused(
        &err,
        "23503",
        "fk_memory_neighbour_check_entry",
        "an unknown entry",
    );

    insert(
        other,
        1,
        workspace,
        json!([{"entry": entry, "cosine": 0.9}]),
    )
    .await
    .expect("the other entry's check");
    sqlx::query("DELETE FROM memory_entry WHERE id = $1")
        .bind(entry)
        .execute(pool)
        .await
        .expect("delete the checked entry");
    let left: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT entry_id FROM memory_neighbour_check ORDER BY 1")
            .fetch_all(pool)
            .await
            .expect("read the rows left");
    assert_eq!(
        left,
        vec![other],
        "deleting an entry deletes its checks, and a check naming it as a neighbour stays"
    );

    db.drop_db().await;
}

/// Inserts one run of the 0062 test, straight into `run`, and answers the statement's result so a
/// refusal can be asserted. `graph` carries an empty snapshot (`ck_run_graph_snapshot`); a
/// `coordinator` or `chat` run has none.
async fn try_coordinator_era_run(
    pool: &sqlx::PgPool,
    (project, item): (uuid::Uuid, Option<uuid::Uuid>),
    (kind, status): (&str, &str),
    (box_id, user): (uuid::Uuid, uuid::Uuid),
) -> Result<uuid::Uuid, sqlx::Error> {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id, \
                          graph_snapshot, started_by) \
         VALUES ($1, $2, $3, $4, 'manual', $5, $6, \
                 CASE WHEN $4 = 'graph' THEN '{}'::jsonb END, $7)",
    )
    .bind(id)
    .bind(project)
    .bind(item)
    .bind(kind)
    .bind(status)
    .bind(box_id)
    .bind(user)
    .execute(pool)
    .await?;
    Ok(id)
}

/// MOD-136 M1 S2: `0062_coordinator_runs.sql` over a v61 schema. A `coordinator` run is refused
/// before it (`run_kind_check`) and admitted after, with no item (`chk_run_coordinator_itemless`);
/// one project holds one live coordinator turn, at each pair of live statuses
/// (`uq_run_coordinator_live`), while a finished one, a live graph run and a live chat run sit
/// beside it; a kind outside the three is refused.
#[tokio::test]
async fn migration_0062_admits_one_live_coordinator_turn_per_owner() {
    use htui_core::model::RunStatus;

    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(61, &db.pool)
        .await
        .expect("apply 0001 through 0061");
    let pool = &db.pool;
    let user = insert_user(pool, "mod136").await;
    let box_id = insert_box(pool, user).await;
    let who = (box_id, user);
    let project = insert_project(pool, user, "coord").await;
    let (item_project, kind) = plant_project_kind(pool, user, "coord-items").await;
    let item = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, title, status, \
         created_by) VALUES ($1, $2, $3, 'RES', 1, 'an item', 'open', $4)",
    )
    .bind(item)
    .bind(item_project)
    .bind(kind)
    .bind(user)
    .execute(pool)
    .await
    .expect("insert an item");

    let err = try_coordinator_era_run(pool, (project, None), ("coordinator", "running"), who)
        .await
        .expect_err("v61 has no coordinator kind");
    assert_eq!(
        refusal_of(&err),
        ("23514".to_owned(), "run_kind_check".to_owned()),
        "a coordinator run before 0062"
    );

    MIGRATOR
        .run_to(62, pool)
        .await
        .expect("apply 0062_coordinator_runs.sql");

    try_coordinator_era_run(pool, (project, None), ("coordinator", "done"), who)
        .await
        .expect("a finished coordinator run, no item");
    let live = try_coordinator_era_run(pool, (project, None), ("coordinator", "running"), who)
        .await
        .expect("a live coordinator run, no item");
    let err = try_coordinator_era_run(
        pool,
        (item_project, Some(item)),
        ("coordinator", "done"),
        who,
    )
    .await
    .expect_err("a coordinator run names no item");
    assert_eq!(
        refusal_of(&err),
        (
            "23514".to_owned(),
            "chk_run_coordinator_itemless".to_owned()
        ),
        "a coordinator run with an item"
    );

    let err = try_coordinator_era_run(pool, (project, None), ("coordinator", "queued"), who)
        .await
        .expect_err("a second live coordinator run is refused");
    assert_eq!(
        refusal_of(&err),
        ("23505".to_owned(), "uq_run_coordinator_live".to_owned()),
        "one live coordinator turn per project"
    );
    try_coordinator_era_run(pool, (project, None), ("coordinator", "failed"), who)
        .await
        .expect("a failed coordinator run beside the live one");
    try_coordinator_era_run(pool, (project, None), ("coordinator", "cancelled"), who)
        .await
        .expect("a cancelled coordinator run beside the live one");
    try_coordinator_era_run(pool, (project, None), ("graph", "running"), who)
        .await
        .expect("a live graph run beside the live coordinator run");
    try_coordinator_era_run(pool, (project, None), ("chat", "running"), who)
        .await
        .expect("a live chat run beside the live coordinator run");
    let err = try_coordinator_era_run(pool, (project, None), ("swarm", "running"), who)
        .await
        .expect_err("a kind outside the three is refused");
    assert_eq!(
        refusal_of(&err),
        ("23514".to_owned(), "run_kind_check".to_owned()),
        "run.kind = 'swarm'"
    );

    // Every pair of live statuses collides, each pair on a project of its own.
    let live_statuses: Vec<&str> = RunStatus::ALL
        .iter()
        .filter(|s| s.is_active())
        .map(|s| s.as_str())
        .collect();
    assert_eq!(
        live_statuses.len(),
        5,
        "queued, running, awaiting_approval, stopped, waiting"
    );
    for (i, first) in live_statuses.iter().enumerate() {
        for (j, second) in live_statuses.iter().enumerate() {
            let pair = insert_project(pool, user, &format!("pair-{i}-{j}")).await;
            try_coordinator_era_run(pool, (pair, None), ("coordinator", first), who)
                .await
                .unwrap_or_else(|err| panic!("a {first} coordinator run: {err}"));
            let err = try_coordinator_era_run(pool, (pair, None), ("coordinator", second), who)
                .await
                .expect_err("a second live coordinator run is refused");
            assert_eq!(
                refusal_of(&err),
                ("23505".to_owned(), "uq_run_coordinator_live".to_owned()),
                "a {second} coordinator run beside a {first} one"
            );
        }
    }

    // Finishing the live turn frees the owner for the next.
    sqlx::query("UPDATE run SET status = 'done', finished_at = now() WHERE id = $1")
        .bind(live)
        .execute(pool)
        .await
        .expect("finish the live turn");
    try_coordinator_era_run(pool, (project, None), ("coordinator", "running"), who)
        .await
        .expect("the next turn once the live one is done");

    db.drop_db().await;
}

/// MOD-136 M1 S2: `uq_run_coordinator_live` indexes exactly the live run statuses,
/// `RunStatus::is_active`, of the `coordinator` kind, one row per project, so the index and the
/// Rust law cannot drift apart (as `uq_run_item_live`'s test pins for graph runs).
#[tokio::test]
async fn uq_run_coordinator_live_matches_run_status_is_active() {
    use htui_core::model::RunStatus;

    let Some(db) = common::fresh_db().await else {
        return;
    };
    let def: String =
        sqlx::query_scalar("SELECT pg_get_indexdef('uq_run_coordinator_live'::regclass)")
            .fetch_one(&db.pool)
            .await
            .expect("read uq_run_coordinator_live");
    assert!(
        def.starts_with(
            "CREATE UNIQUE INDEX uq_run_coordinator_live ON public.run USING btree (project_id)"
        ),
        "one row per project, got {def}"
    );
    let quoted: BTreeSet<&str> = def.split('\'').skip(1).step_by(2).collect();
    let expected: BTreeSet<&str> = RunStatus::ALL
        .iter()
        .filter(|s| s.is_active())
        .map(|s| s.as_str())
        .chain(["coordinator"])
        .collect();
    assert_eq!(
        quoted, expected,
        "the index covers coordinator runs at exactly the live statuses, got {def}"
    );

    db.drop_db().await;
}

/// MOD-136 M1 S6: `activity_event_write` flags a coordinator turn's event as a conversation
/// (`chat`, with no item), as it does a chat's, so the feed replays the step; a graph run's event
/// keeps `chat = false`.
#[tokio::test]
async fn migration_0062_flags_a_coordinator_turns_events_as_a_conversation() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let box_id = db.store.this_box().as_uuid();
    let who = (box_id, user);
    let (project, _) = plant_project_kind(pool, user, "flags").await;

    let mut seen = Vec::new();
    for kind in ["coordinator", "chat", "graph"] {
        let run = try_coordinator_era_run(pool, (project, None), (kind, "done"), who)
            .await
            .unwrap_or_else(|err| panic!("a finished {kind} run: {err}"));
        sqlx::query(
            "INSERT INTO run_step (run_id, position, phase_name, status) \
             VALUES ($1, 0, 'turn', 'running')",
        )
        .bind(run)
        .execute(pool)
        .await
        .expect("insert a running step");
        sqlx::query("UPDATE run_step SET status = 'failed' WHERE run_id = $1")
            .bind(run)
            .execute(pool)
            .await
            .expect("fail the step");
        let event: (String, bool, Option<uuid::Uuid>, Option<uuid::Uuid>) = sqlx::query_as(
            "SELECT kind, chat, item_id, step_id FROM activity_event WHERE run_id = $1",
        )
        .bind(run)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|err| panic!("read the {kind} run's event: {err}"));
        seen.push((kind, event.0, event.1, event.2, event.3.is_some()));
    }
    assert_eq!(
        seen,
        vec![
            ("coordinator", "step_failed".to_owned(), true, None, true),
            ("chat", "step_failed".to_owned(), true, None, true),
            ("graph", "step_failed".to_owned(), false, None, true),
        ],
        "a coordinator turn's failed step reads as a conversation, as a chat's does"
    );

    db.drop_db().await;
}

/// MOD-136 M2 S1: `0063_coordinator_proposals.sql` over a v62 schema holding a project, a box, a user, three
/// items, a requirement, a live `addresses` citation of the first item, and a coordinator run with its
/// step. `item_draft` and `requirement_draft` take a nullable `for_item_id` that deleting the item
/// cascades; `citation_proposal` admits a `reconfirm` with no draft and an `amend` with one, refuses the
/// shapes `chk_citation_proposal_amend`, `_action`, `_rationale`, `_status` and `_decided` name, takes
/// only a cited `(item, requirement, kind)` (live or tombstoned), and goes with its item, its draft and
/// its run. Every column, index and constraint is commented, and the table says it is not mirrored.
#[tokio::test]
async fn migration_0063_holds_coordinator_proposals() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(62, &db.pool)
        .await
        .expect("apply 0001 through 0062");
    let pool = &db.pool;
    let user = insert_user(pool, "mod136m2").await;
    let box_id = insert_box(pool, user).await;
    let pk = plant_project_kind(pool, user, "proposals").await;
    let item = plant_item(pool, pk, 1, "open", None, user).await;
    let other = plant_item(pool, pk, 2, "open", None, user).await;
    let third = plant_item(pool, pk, 3, "open", None, user).await;
    let area = insert_requirement_area(pool, pk.0, "ENT").await;
    let requirement = try_requirement(
        pool,
        pk.0,
        area,
        "ENT",
        Some(1),
        "R-ENT-1",
        None,
        None,
        user,
    )
    .await
    .expect("plant a requirement");
    for cited in [item, third] {
        sqlx::query(
            "INSERT INTO item_requirement (item_id, requirement_id, kind, requirement_version) \
             VALUES ($1, $2, 'addresses', 1)",
        )
        .bind(cited)
        .bind(requirement)
        .execute(pool)
        .await
        .expect("plant a live citation");
    }
    let run = try_coordinator_era_run(
        pool,
        (pk.0, None),
        ("coordinator", "running"),
        (box_id, user),
    )
    .await
    .expect("plant a coordinator run");
    let step: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO run_step (run_id, position, phase_name, status) \
         VALUES ($1, 0, 'turn', 'running') RETURNING id",
    )
    .bind(run)
    .fetch_one(pool)
    .await
    .expect("plant a coordinator step");

    MIGRATOR.run_to(63, pool).await.expect("apply 0063");

    // for_item_id on both draft tables: admitted, null by default, and the item's deletion takes
    // the draft with it.
    let item_draft = async |for_item: Option<uuid::Uuid>| -> Result<uuid::Uuid, sqlx::Error> {
        sqlx::query_scalar(
            "INSERT INTO item_draft (id, project_id, kind_id, title, run_id, step_id, for_item_id) \
             VALUES ($1, $2, $3, 'a follow-up', $4, $5, $6) RETURNING id",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(pk.0)
        .bind(pk.1)
        .bind(run)
        .bind(step)
        .bind(for_item)
        .fetch_one(pool)
        .await
    };
    let amend_draft = async |for_item: Option<uuid::Uuid>| -> Result<uuid::Uuid, sqlx::Error> {
        sqlx::query_scalar(
            "INSERT INTO requirement_draft (id, op, project_id, target_id, base_version, body, \
                                            why, run_id, step_id, for_item_id) \
             VALUES ($1, 'amend', $2, $3, 1, 'a new body', 'why', $4, $5, $6) RETURNING id",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(pk.0)
        .bind(requirement)
        .bind(run)
        .bind(step)
        .bind(for_item)
        .fetch_one(pool)
        .await
    };
    let untargeted = item_draft(None)
        .await
        .expect("an item draft with no target");
    let (for_other_item, for_other_requirement) = (
        item_draft(Some(other))
            .await
            .expect("an item draft for an item"),
        amend_draft(Some(other))
            .await
            .expect("a requirement draft for an item"),
    );
    let targets: Vec<(Option<uuid::Uuid>, Option<uuid::Uuid>)> = sqlx::query_as(
        "SELECT (SELECT for_item_id FROM item_draft WHERE id = $1), \
                (SELECT for_item_id FROM requirement_draft WHERE id = $2)",
    )
    .bind(untargeted)
    .bind(for_other_requirement)
    .fetch_all(pool)
    .await
    .expect("read the targets");
    assert_eq!(
        targets,
        vec![(None, Some(other))],
        "for_item_id is NULL unless given"
    );
    sqlx::query("DELETE FROM item WHERE id = $1")
        .bind(other)
        .execute(pool)
        .await
        .expect("delete the item the drafts are for");
    let left: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM item_draft UNION ALL SELECT id FROM requirement_draft")
            .fetch_all(pool)
            .await
            .expect("read the drafts left");
    assert_eq!(
        left,
        vec![untargeted],
        "deleting the item deletes the item draft and the requirement draft for it ({for_other_item}, \
         {for_other_requirement}), and leaves an untargeted one"
    );

    // citation_proposal: one reconfirm with no draft, then the shapes the CHECKs refuse.
    let proposal = async |item: uuid::Uuid,
                          kind: &str,
                          action: &str,
                          draft: Option<uuid::Uuid>,
                          rationale: &str|
           -> Result<uuid::Uuid, sqlx::Error> {
        sqlx::query_scalar(
            "INSERT INTO citation_proposal (id, item_id, requirement_id, kind, version_seen, \
                                            action, requirement_draft_id, rationale, run_id, \
                                            step_id) \
             VALUES ($1, $2, $3, $4, 1, $5, $6, $7, $8, $9) RETURNING id",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(item)
        .bind(requirement)
        .bind(kind)
        .bind(action)
        .bind(draft)
        .bind(rationale)
        .bind(run)
        .bind(step)
        .fetch_one(pool)
        .await
    };
    let reconfirm = proposal(item, "addresses", "reconfirm", None, "still holds")
        .await
        .expect("a reconfirm with no draft is admitted");
    let (status, decided, created): (String, bool, bool) = sqlx::query_as(
        "SELECT status, decided_at IS NOT NULL OR decided_by IS NOT NULL, created_at IS NOT NULL \
           FROM citation_proposal WHERE id = $1",
    )
    .bind(reconfirm)
    .fetch_one(pool)
    .await
    .expect("read the proposal");
    assert_eq!(
        (status.as_str(), decided, created),
        ("pending", false, true),
        "a new proposal is pending, undecided and stamped"
    );

    let own_draft = amend_draft(Some(item))
        .await
        .expect("a requirement draft for the item");
    for (what, result, constraint) in [
        (
            "an amend with no draft",
            proposal(item, "addresses", "amend", None, "why").await,
            "chk_citation_proposal_amend",
        ),
        (
            "a reconfirm with a draft",
            proposal(item, "addresses", "reconfirm", Some(own_draft), "why").await,
            "chk_citation_proposal_amend",
        ),
        (
            "an unknown action",
            proposal(item, "addresses", "ignore", None, "why").await,
            "chk_citation_proposal_action",
        ),
        (
            "a blank rationale",
            proposal(item, "addresses", "reconfirm", None, "   ").await,
            "chk_citation_proposal_rationale",
        ),
        (
            "a rationale over 2 KiB",
            proposal(item, "addresses", "reconfirm", None, &"x".repeat(2049)).await,
            "chk_citation_proposal_rationale",
        ),
    ] {
        let err = result.expect_err(what);
        assert_eq!(
            refusal_of(&err),
            ("23514".to_owned(), constraint.to_owned()),
            "{what}"
        );
    }
    proposal(item, "addresses", "reconfirm", None, &"x".repeat(2048))
        .await
        .expect("a rationale of exactly 2 KiB");
    let err = proposal(item, "reserves", "reconfirm", None, "why")
        .await
        .expect_err("a proposal on a kind the item does not cite");
    assert_eq!(
        refusal_of(&err),
        (
            "23503".to_owned(),
            "fk_citation_proposal_citation".to_owned()
        ),
        "a proposal names a cited (item, requirement, kind)"
    );
    let amend = proposal(item, "addresses", "amend", Some(own_draft), "reword it")
        .await
        .expect("an amend with its requirement draft is admitted");

    // The decision columns: a pending row carries none, a decided one carries both.
    let decide = async |status: &str, by: Option<uuid::Uuid>, at: bool| {
        sqlx::query(
            "UPDATE citation_proposal \
                SET status = $2, decided_by = $3, decided_at = CASE WHEN $4 THEN now() END \
              WHERE id = $1",
        )
        .bind(reconfirm)
        .bind(status)
        .bind(by)
        .bind(at)
        .execute(pool)
        .await
    };
    for (what, result, constraint) in [
        (
            "a pending proposal with a decider",
            decide("pending", Some(user), true).await,
            "chk_citation_proposal_decided",
        ),
        (
            "an accepted proposal with no decider",
            decide("accepted", None, false).await,
            "chk_citation_proposal_decided",
        ),
        (
            "an unknown status",
            decide("withdrawn", Some(user), true).await,
            "chk_citation_proposal_status",
        ),
    ] {
        let err = result.expect_err(what);
        assert_eq!(
            refusal_of(&err),
            ("23514".to_owned(), constraint.to_owned()),
            "{what}"
        );
    }
    decide("accepted", Some(user), true)
        .await
        .expect("an accepted proposal with its decider");
    decide("rejected", Some(user), true)
        .await
        .expect("a rejected proposal with its decider");

    // A tombstoned citation still holds a proposal: the key is the row's, live or not.
    sqlx::query("UPDATE item_requirement SET deleted_at = now() WHERE item_id = $1")
        .bind(item)
        .execute(pool)
        .await
        .expect("tombstone the citation");
    proposal(item, "addresses", "reconfirm", None, "kept on a tombstone")
        .await
        .expect("a proposal on a tombstoned citation");

    // Cascades: the draft takes its amend, the item takes its proposals, the run takes the rest.
    sqlx::query("DELETE FROM requirement_draft WHERE id = $1")
        .bind(own_draft)
        .execute(pool)
        .await
        .expect("delete the amend's draft");
    let amends: i64 = sqlx::query_scalar("SELECT count(*) FROM citation_proposal WHERE id = $1")
        .bind(amend)
        .fetch_one(pool)
        .await
        .expect("count the amend");
    assert_eq!(
        amends, 0,
        "deleting its requirement draft deletes the amend"
    );
    proposal(third, "addresses", "reconfirm", None, "for the third")
        .await
        .expect("a proposal of the third item");
    let by_item = async |item: uuid::Uuid| -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM citation_proposal WHERE item_id = $1")
            .bind(item)
            .fetch_one(pool)
            .await
            .expect("count an item's proposals")
    };
    assert_eq!((by_item(item).await, by_item(third).await), (3, 1));
    sqlx::query("DELETE FROM item WHERE id = $1")
        .bind(third)
        .execute(pool)
        .await
        .expect("delete the third item");
    assert_eq!(
        by_item(third).await,
        0,
        "deleting the item deletes its proposals"
    );
    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect("delete the run");
    assert_eq!(
        common::count(pool, "citation_proposal").await,
        0,
        "deleting the run deletes the proposals"
    );

    // Not mirrored; every column, index and constraint says what MOD-136 M2 gave it.
    let on_table: Option<String> =
        sqlx::query_scalar("SELECT obj_description('citation_proposal'::regclass, 'pg_class')")
            .fetch_one(pool)
            .await
            .expect("table comment");
    assert!(
        on_table.as_deref().is_some_and(
            |text| text.starts_with("MOD-136 M2 D6: ") && text.ends_with("Not mirrored.")
        ),
        "the table comment says whose it is and ends with Not mirrored., got {on_table:?}"
    );
    let uncommented: Vec<String> = sqlx::query_scalar(
        "SELECT a.attname::text FROM pg_attribute a \
          WHERE a.attrelid = 'citation_proposal'::regclass AND a.attnum > 0 \
            AND NOT a.attisdropped \
            AND coalesce(col_description(a.attrelid, a.attnum), '') NOT LIKE 'MOD-136 M2 D6: %' \
          ORDER BY a.attnum",
    )
    .fetch_all(pool)
    .await
    .expect("column comments");
    assert!(
        uncommented.is_empty(),
        "every column of citation_proposal has a comment starting `MOD-136 M2 D6: `, missing: {uncommented:?}"
    );
    let for_item_comments: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT c.relname::text, col_description(a.attrelid, a.attnum) \
           FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid \
          WHERE a.attname = 'for_item_id' AND c.relname IN ('item_draft', 'requirement_draft') \
          ORDER BY c.relname",
    )
    .fetch_all(pool)
    .await
    .expect("for_item_id comments");
    assert_eq!(
        for_item_comments.len(),
        2,
        "both draft tables have the column"
    );
    for (table, comment) in &for_item_comments {
        assert!(
            comment
                .as_deref()
                .is_some_and(|text| text.starts_with("MOD-136 M2 D5: ")),
            "{table}.for_item_id has a MOD-136 M2 D5 comment, got {comment:?}"
        );
    }
    let uncommented: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM ( \
             SELECT conname::text AS name, obj_description(oid, 'pg_constraint') AS comment \
               FROM pg_constraint WHERE conrelid = 'citation_proposal'::regclass \
                AND (contype = 'c' OR conname LIKE 'fk_citation_proposal_%') \
             UNION ALL \
             SELECT i.indexname::text, obj_description(format('%I.%I', i.schemaname, i.indexname)::regclass, 'pg_class') \
               FROM pg_indexes i WHERE i.tablename IN ('citation_proposal', 'item_draft', 'requirement_draft') \
                AND i.indexname IN ('idx_citation_proposal_item_pending', 'idx_citation_proposal_run', \
                                    'idx_citation_proposal_step', 'idx_citation_proposal_draft', \
                                    'idx_citation_proposal_citation', \
                                    'idx_item_draft_for_item', 'idx_requirement_draft_for_item') \
         ) named WHERE coalesce(comment, '') NOT LIKE 'MOD-136 M2 D_: %' ORDER BY name",
    )
    .fetch_all(pool)
    .await
    .expect("constraint and index comments");
    assert!(
        uncommented.is_empty(),
        "every constraint and index MOD-136 M2 adds is commented, missing: {uncommented:?}"
    );
    let indexes: BTreeSet<String> = sqlx::query_scalar(
        "SELECT indexname::text FROM pg_indexes \
          WHERE tablename IN ('citation_proposal', 'item_draft', 'requirement_draft')",
    )
    .fetch_all(pool)
    .await
    .expect("indexes")
    .into_iter()
    .collect();
    for idx in [
        "idx_citation_proposal_item_pending",
        "idx_citation_proposal_run",
        "idx_citation_proposal_step",
        "idx_citation_proposal_draft",
        "idx_citation_proposal_citation",
        "idx_item_draft_for_item",
        "idx_requirement_draft_for_item",
    ] {
        assert!(indexes.contains(idx), "missing index {idx}: {indexes:?}");
    }
    // Review F1 5: the composite foreign key to the citation is backed by an index on its columns,
    // in the key's order, so a deleted citation (or item, or requirement) finds its proposals.
    let backing: Vec<String> = sqlx::query_scalar(
        "SELECT a.attname::text \
           FROM pg_index i \
           JOIN pg_class c ON c.oid = i.indexrelid \
           CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY AS k(attnum, ord) \
           JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum \
          WHERE c.relname = 'idx_citation_proposal_citation' ORDER BY k.ord",
    )
    .fetch_all(pool)
    .await
    .expect("the columns of the citation foreign key's index");
    assert_eq!(
        backing,
        ["item_id", "requirement_id", "kind"],
        "fk_citation_proposal_citation is backed by an index on its columns"
    );

    db.drop_db().await;
}

/// MOD-136 M3 S1: `0064_coordinator_checklist_turns.sql` over a v63 schema holding a project, a box, a
/// user, a finished graph run and a finished coordinator turn. `run.checklist_of` is absent before it
/// and NULL on every existing row after; a coordinator turn names a run through it, a second turn of
/// the same run (`uq_run_checklist_of`, whatever either's status) and a graph or chat run that names
/// one (`chk_run_checklist_of`) are refused; turns that name none sit side by side; deleting the graph
/// run deletes its turn. The column, the check and the index are commented, and so is the key.
#[tokio::test]
async fn migration_0064_opens_one_checklist_turn_per_graph_run() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(63, &db.pool)
        .await
        .expect("apply 0001 through 0063");
    let pool = &db.pool;
    let user = insert_user(pool, "mod136m3").await;
    let box_id = insert_box(pool, user).await;
    let who = (box_id, user);
    let project = insert_project(pool, user, "checklist").await;
    let graph = try_coordinator_era_run(pool, (project, None), ("graph", "done"), who)
        .await
        .expect("plant a finished graph run");
    try_coordinator_era_run(pool, (project, None), ("coordinator", "done"), who)
        .await
        .expect("plant a finished coordinator turn");

    sqlx::query("UPDATE run SET checklist_of = $1 WHERE id = $1")
        .bind(graph)
        .execute(pool)
        .await
        .expect_err("v63 has no checklist_of column");

    MIGRATOR
        .run_to(64, pool)
        .await
        .expect("apply 0064_coordinator_checklist_turns.sql");

    let named: i64 = sqlx::query_scalar("SELECT count(*) FROM run WHERE checklist_of IS NOT NULL")
        .fetch_one(pool)
        .await
        .expect("count the runs that name a graph run");
    assert_eq!(named, 0, "an existing run names none");

    // A run of `kind`, `status`, naming `of` as the graph run its checklist is for.
    let insert = async |kind: &str, status: &str, of: Option<uuid::Uuid>| {
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO run (id, project_id, kind, mode, status, target_box_id, graph_snapshot, \
                              started_by, checklist_of) \
             VALUES ($1, $2, $3, 'manual', $4, $5, CASE WHEN $3 = 'graph' THEN '{}'::jsonb END, \
                     $6, $7)",
        )
        .bind(id)
        .bind(project)
        .bind(kind)
        .bind(status)
        .bind(box_id)
        .bind(user)
        .bind(of)
        .execute(pool)
        .await
        .map(|_| id)
    };

    insert("coordinator", "done", None)
        .await
        .expect("a second turn naming no graph run");
    let turn = insert("coordinator", "done", Some(graph))
        .await
        .expect("a coordinator turn names the graph run its checklist is for");
    for status in ["done", "failed", "cancelled", "running"] {
        let err = insert("coordinator", status, Some(graph))
            .await
            .expect_err("a second checklist turn of one graph run");
        assert_eq!(
            refusal_of(&err),
            ("23505".to_owned(), "uq_run_checklist_of".to_owned()),
            "a {status} turn of a graph run whose checklist has a turn"
        );
    }
    for kind in ["graph", "chat"] {
        let err = insert(kind, "done", Some(graph))
            .await
            .expect_err("only a coordinator turn names a graph run");
        assert_eq!(
            refusal_of(&err),
            ("23514".to_owned(), "chk_run_checklist_of".to_owned()),
            "a {kind} run that names a graph run"
        );
    }
    let err = insert("coordinator", "done", Some(uuid::Uuid::now_v7()))
        .await
        .expect_err("a checklist of a run that does not exist");
    assert_eq!(
        refusal_of(&err),
        ("23503".to_owned(), "fk_run_checklist_of".to_owned()),
        "the graph run is a stored run"
    );

    let comments: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT col_description('run'::regclass, \
                    (SELECT attnum FROM pg_attribute \
                      WHERE attrelid = 'run'::regclass AND attname = 'checklist_of')) \
         UNION ALL \
         SELECT obj_description(oid, 'pg_constraint') FROM pg_constraint \
          WHERE conrelid = 'run'::regclass AND conname = 'chk_run_checklist_of' \
         UNION ALL \
         SELECT obj_description(oid, 'pg_constraint') FROM pg_constraint \
          WHERE conrelid = 'run'::regclass AND conname = 'fk_run_checklist_of' \
         UNION ALL \
         SELECT obj_description('uq_run_checklist_of'::regclass, 'pg_class')",
    )
    .fetch_all(pool)
    .await
    .expect("read the comments");
    assert_eq!(
        comments.len(),
        4,
        "the column, the check, the key and the index"
    );
    for comment in comments {
        assert!(
            comment.is_some_and(|text| text.starts_with("MOD-136")),
            "every object 0064 adds says where it comes from"
        );
    }

    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(graph)
        .execute(pool)
        .await
        .expect("delete the graph run");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM run WHERE id = $1")
        .bind(turn)
        .fetch_one(pool)
        .await
        .expect("count the turn");
    assert_eq!(left, 0, "deleting the graph run deletes its checklist turn");

    db.drop_db().await;
}

/// MOD-136 M4 S1: `0065_coordinator_relays.sql` over a v64 schema holding a project, a box, a user, a
/// workspace turn and a graph run. `run.relayed_from` is absent before it and NULL on every existing
/// row after; a coordinator turn names the workspace turn that relayed it, several turns may name the
/// same origin, a graph or chat run that names one (`chk_run_relayed_from`) and a coordinator turn
/// that names both a graph run and an origin (`chk_run_relayed_not_checklist`) are refused; deleting
/// the origin leaves the relayed turn standing with its link NULL. Every object it adds is commented.
#[tokio::test]
async fn migration_0065_links_a_relayed_turn_to_the_turn_that_relayed_it() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(64, &db.pool)
        .await
        .expect("apply 0001 through 0064");
    let pool = &db.pool;
    let user = insert_user(pool, "mod136m4").await;
    let box_id = insert_box(pool, user).await;
    let who = (box_id, user);
    let project = insert_project(pool, user, "relays").await;
    let other = insert_project(pool, user, "relaytarget").await;
    let graph = try_coordinator_era_run(pool, (project, None), ("graph", "done"), who)
        .await
        .expect("plant a finished graph run");
    let origin = try_coordinator_era_run(pool, (project, None), ("coordinator", "running"), who)
        .await
        .expect("plant a live coordinator turn");

    sqlx::query("UPDATE run SET relayed_from = $1 WHERE id = $1")
        .bind(origin)
        .execute(pool)
        .await
        .expect_err("v64 has no relayed_from column");

    MIGRATOR
        .run_to(65, pool)
        .await
        .expect("apply 0065_coordinator_relays.sql");

    let named: i64 = sqlx::query_scalar("SELECT count(*) FROM run WHERE relayed_from IS NOT NULL")
        .fetch_one(pool)
        .await
        .expect("count the runs that name an origin");
    assert_eq!(named, 0, "an existing run names none");

    // A run of `kind` and `status` on `on`, relayed by `from`, the checklist of `of`.
    let insert = async |kind: &str,
                        status: &str,
                        on: uuid::Uuid,
                        from: Option<uuid::Uuid>,
                        of: Option<uuid::Uuid>| {
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO run (id, project_id, kind, mode, status, target_box_id, graph_snapshot, \
                              started_by, relayed_from, checklist_of) \
             VALUES ($1, $2, $3, 'manual', $4, $5, CASE WHEN $3 = 'graph' THEN '{}'::jsonb END, \
                     $6, $7, $8)",
        )
        .bind(id)
        .bind(on)
        .bind(kind)
        .bind(status)
        .bind(box_id)
        .bind(user)
        .bind(from)
        .bind(of)
        .execute(pool)
        .await
        .map(|_| id)
    };

    let turn = insert("coordinator", "done", other, Some(origin), None)
        .await
        .expect("a coordinator turn names the turn that relayed it");
    insert("coordinator", "done", other, Some(origin), None)
        .await
        .expect("an origin may relay to the same project again once its turn ended");
    insert("coordinator", "done", project, Some(origin), None)
        .await
        .expect("and to several projects: no unique index on the link");
    for kind in ["graph", "chat"] {
        let err = insert(kind, "done", other, Some(origin), None)
            .await
            .expect_err("only a coordinator turn is relayed");
        assert_eq!(
            refusal_of(&err),
            ("23514".to_owned(), "chk_run_relayed_from".to_owned()),
            "a {kind} run that names an origin"
        );
    }
    let err = insert("coordinator", "done", other, Some(origin), Some(graph))
        .await
        .expect_err("a turn is a checklist or a relay, never both");
    assert_eq!(
        refusal_of(&err),
        (
            "23514".to_owned(),
            "chk_run_relayed_not_checklist".to_owned()
        ),
        "a checklist turn that names an origin"
    );
    let err = insert(
        "coordinator",
        "done",
        other,
        Some(uuid::Uuid::now_v7()),
        None,
    )
    .await
    .expect_err("an origin that does not exist");
    assert_eq!(
        refusal_of(&err),
        ("23503".to_owned(), "fk_run_relayed_from".to_owned()),
        "the origin is a stored run"
    );

    let comments: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT col_description('run'::regclass, \
                    (SELECT attnum FROM pg_attribute \
                      WHERE attrelid = 'run'::regclass AND attname = 'relayed_from')) \
         UNION ALL \
         SELECT obj_description(oid, 'pg_constraint') FROM pg_constraint \
          WHERE conrelid = 'run'::regclass AND conname = 'fk_run_relayed_from' \
         UNION ALL \
         SELECT obj_description(oid, 'pg_constraint') FROM pg_constraint \
          WHERE conrelid = 'run'::regclass AND conname = 'chk_run_relayed_from' \
         UNION ALL \
         SELECT obj_description(oid, 'pg_constraint') FROM pg_constraint \
          WHERE conrelid = 'run'::regclass AND conname = 'chk_run_relayed_not_checklist' \
         UNION ALL \
         SELECT obj_description('idx_run_relayed_from'::regclass, 'pg_class')",
    )
    .fetch_all(pool)
    .await
    .expect("read the comments");
    assert_eq!(
        comments.len(),
        5,
        "the column, the key, the two checks and the index"
    );
    for comment in comments {
        assert!(
            comment.is_some_and(|text| text.starts_with("MOD-136")),
            "every object 0065 adds says where it comes from"
        );
    }

    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(origin)
        .execute(pool)
        .await
        .expect("delete the origin turn");
    let relinked: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT relayed_from FROM run WHERE id = $1")
            .bind(turn)
            .fetch_one(pool)
            .await
            .expect("the relayed turn stands");
    assert_eq!(
        relinked, None,
        "deleting the origin leaves the relayed turn standing, unlinked"
    );

    db.drop_db().await;
}
