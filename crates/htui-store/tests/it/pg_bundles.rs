//! MOD-128 M1's tools store (`htui_core::store::BundleStore`, plan D5-D8, D13) over Postgres:
//! the `BUNDLE_CASES` against `PgStore` and the `Writer`'s online arm, then what only Postgres
//! shows (the seed at connect, two seeds racing, the foreign keys behind the store's refusals).
//!
//! Each conformance case gets its own `demo_db`: every case writes, and the cases read the
//! fixture's projects. Raw statements are `sqlx::query`, unchecked, so the file adds nothing to
//! `.sqlx`. With `HTUI_TEST_DATABASE_URL` unset each case prints `common::SKIP` and passes.
#![cfg(feature = "demo")]

use htui_core::fixtures::ids;
use std::time::Duration;

use htui_core::model::bundle::{BundlePartKind, bundled};
use htui_core::model::{
    BlockedPart, BundleSeedReport, McpServer, McpServerId, PartServer, StoredBundle,
};
use htui_core::store::bundle::conformance::{BUNDLE_CASES, run_bundle_case};
use htui_core::store::{BundleStore, StoreError, WriteStore, bundle_part_not_switchable};
use htui_store::Writer;
use htui_store::pg::PgStore;
use htui_store::testkit as common;

#[tokio::test]
async fn bundle_cases_pass_on_pg() {
    for name in BUNDLE_CASES {
        let Some(db) = Box::pin(common::demo_db()).await else {
            return; // `common` printed the skip line already.
        };
        println!("bundle case {name}");
        run_bundle_case(name, &db.store).await;
        db.drop_db().await;
    }
}

#[tokio::test]
async fn bundle_cases_pass_on_the_online_writer() {
    for name in BUNDLE_CASES {
        let Some(db) = Box::pin(common::demo_db()).await else {
            return;
        };
        println!("bundle case {name} through the writer");
        run_bundle_case(name, &Writer::Online(db.store.clone())).await;
        db.drop_db().await;
    }
}

/// Every `(entry, part, server name)` the bundled catalogue links, in entry then part order.
fn bundled_links() -> Vec<(String, String, String)> {
    bundled()
        .entries
        .iter()
        .flat_map(|(key, entry)| {
            entry.parts.iter().filter_map(move |part| {
                part.server()
                    .map(|server| (key.clone(), part.key.clone(), server.name.clone()))
            })
        })
        .collect()
}

/// `(entry, part, server name)` of every stored link, in entry then part order.
async fn stored_links<S: BundleStore + WriteStore>(store: &S) -> Vec<(String, String, String)> {
    let servers = store.mcp_servers().await.expect("mcp_servers");
    let name_of = |id| {
        servers
            .iter()
            .find(|row: &&McpServer| row.id == id)
            .map(|row| row.name.clone())
            .expect("every linked row is listed")
    };
    store
        .bundle_entries()
        .await
        .expect("bundle_entries")
        .into_iter()
        .flat_map(|entry| {
            let key = entry.key.clone();
            entry
                .parts
                .into_iter()
                .map(move |link| (key.clone(), link.part, link.server))
        })
        .map(|(key, part, server)| (key, part, name_of(server)))
        .collect()
}

/// The raw `bundle_entry` and owned `mcp_server` rows with their stamps, to show a connect
/// rewrote nothing.
async fn raw_rows(pool: &sqlx::PgPool) -> (Vec<(String, i32, String)>, Vec<(String, String)>) {
    let entries = sqlx::query_as(
        "SELECT key, revision, updated_at::text FROM bundle_entry ORDER BY key COLLATE \"C\"",
    )
    .fetch_all(pool)
    .await
    .expect("read bundle_entry");
    let servers = sqlx::query_as(
        "SELECT s.name, s.updated_at::text FROM mcp_server s \
           JOIN bundle_part p ON p.mcp_server_id = s.id ORDER BY s.name COLLATE \"C\"",
    )
    .fetch_all(pool)
    .await
    .expect("read the owned rows");
    (entries, servers)
}

#[tokio::test]
async fn a_fresh_connect_seeds_the_catalogue_and_a_reconnect_writes_nothing() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let entries: Vec<StoredBundle> = db.store.bundle_entries().await.expect("bundle_entries");
    assert_eq!(
        entries
            .iter()
            .map(|entry| (entry.key.as_str(), entry.revision))
            .collect::<Vec<_>>(),
        bundled()
            .entries
            .keys()
            .map(|key| (key.as_str(), bundled().revision))
            .collect::<Vec<_>>(),
        "the first connect stores every bundled entry at the catalogue's revision"
    );
    assert_eq!(
        stored_links(&db.store).await,
        bundled_links(),
        "every mcp_server part is linked to a row of its name"
    );
    let author = db.store.this_user();
    let servers = db.store.mcp_servers().await.expect("mcp_servers");
    assert!(
        servers.iter().all(|row| row.created_by == author),
        "the connect's user authored the seeded rows: {servers:?}"
    );
    let before = raw_rows(&db.pool).await;

    let again = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("reconnect")
        .store;
    assert_eq!(
        raw_rows(&db.pool).await,
        before,
        "a reconnect writes nothing: every entry and owned row keeps its updated_at"
    );
    assert_eq!(
        again
            .seed_bundles(bundled(), author)
            .await
            .expect("seed again"),
        BundleSeedReport::default(),
        "nothing is owed"
    );

    db.drop_db().await;
}

#[tokio::test]
async fn two_first_connects_seed_once() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    // Back to a database no seed has reached: the links, the entries, then the rows they held.
    sqlx::query("DELETE FROM bundle_entry")
        .execute(&db.pool)
        .await
        .expect("drop the entries and their links");
    sqlx::query("DELETE FROM mcp_server")
        .execute(&db.pool)
        .await
        .expect("drop the rows the links held");
    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a second store")
        .store;
    assert_eq!(
        common::count(&db.pool, "bundle_entry").await,
        bundled().entries.len() as i64,
        "a connect over an unseeded database seeds"
    );
    sqlx::query("DELETE FROM bundle_entry")
        .execute(&db.pool)
        .await
        .expect("drop the entries again");
    sqlx::query("DELETE FROM mcp_server")
        .execute(&db.pool)
        .await
        .expect("drop the rows again");

    let author = db.store.this_user();
    let (first, second) = tokio::join!(
        db.store.seed_bundles(bundled(), author),
        other.seed_bundles(bundled(), author)
    );
    let (first, second) = (first.expect("first seed"), second.expect("second seed"));
    let names: Vec<String> = bundled_links()
        .into_iter()
        .map(|(_, _, name)| name)
        .collect();
    let mut linked = [first.linked.clone(), second.linked.clone()];
    linked.sort();
    assert_eq!(
        linked,
        [Vec::new(), names.clone()],
        "one seed links every part, the other finds nothing owed: {first:?} / {second:?}"
    );
    assert_eq!(
        stored_links(&db.store).await,
        bundled_links(),
        "every part is linked once"
    );
    assert_eq!(
        common::count(&db.pool, "mcp_server").await,
        names.len() as i64,
        "one row per part"
    );

    db.drop_db().await;
}

#[tokio::test]
async fn deleting_an_owned_server_by_sql_is_restricted() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let owned: uuid::Uuid = sqlx::query_scalar("SELECT mcp_server_id FROM bundle_part LIMIT 1")
        .fetch_one(&db.pool)
        .await
        .expect("the seed linked a row");
    let err = sqlx::query("DELETE FROM mcp_server WHERE id = $1")
        .bind(owned)
        .execute(&db.pool)
        .await
        .expect_err("an owned row is held by its link");
    let database = err.as_database_error().expect("a database error");
    assert_eq!(
        database.code().as_deref(),
        Some("23001"),
        "ON DELETE RESTRICT on Postgres 18"
    );
    assert_eq!(database.constraint(), Some("fk_bundle_part_server"));

    db.drop_db().await;
}

#[tokio::test]
async fn a_switch_naming_an_unlinked_part_is_refused_by_the_foreign_key() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (entry, part) = bundled()
        .entries
        .iter()
        .find_map(|(key, entry)| {
            entry
                .parts
                .iter()
                .find(|part| !part.switchable())
                .map(|part| (key.as_str(), part.key.as_str()))
        })
        .expect("the bundled catalogue has an observed part");
    let err = sqlx::query(
        "INSERT INTO bundle_switch (project_id, entry, part, enabled) VALUES ($1, $2, $3, true)",
    )
    .bind(ids::PROJECT_HTUI.as_uuid())
    .bind(entry)
    .bind(part)
    .execute(&db.pool)
    .await
    .expect_err("an observed part has no link");
    let database = err.as_database_error().expect("a database error");
    assert_eq!(database.code().as_deref(), Some("23503"));
    assert_eq!(database.constraint(), Some("fk_bundle_switch_part"));

    assert_eq!(
        db.store
            .set_bundle_switch(ids::PROJECT_HTUI, entry, Some(part), Some(true))
            .await,
        Err(StoreError::Constraint(bundle_part_not_switchable(
            entry, part
        ))),
        "the store answers the shared sentence"
    );
    assert_eq!(common::count(&db.pool, "bundle_switch").await, 0);

    db.drop_db().await;
}

#[tokio::test]
async fn a_project_delete_cascades_its_switches() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let entry = bundled()
        .entries
        .keys()
        .next()
        .expect("the bundled catalogue has an entry");
    for project in [ids::PROJECT_VULKAN, ids::PROJECT_AGY] {
        db.store
            .set_bundle_switch(project, entry, None, Some(true))
            .await
            .expect("store a switch");
    }
    assert_eq!(common::count(&db.pool, "bundle_switch").await, 2);

    db.store
        .delete_project(ids::PROJECT_VULKAN)
        .await
        .expect("delete vulkan");
    let left: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT project_id FROM bundle_switch")
        .fetch_all(&db.pool)
        .await
        .expect("read the switches");
    assert_eq!(
        left,
        [ids::PROJECT_AGY.as_uuid()],
        "the deleted project's switch went, another project's stayed"
    );

    db.drop_db().await;
}

/// Inserts a person's `mcp_server` row named `name` in a transaction left open, so a seed's
/// lock-free read and its re-read under the advisory lock both miss it while its index entry
/// already holds the name.
async fn a_person_takes(
    pool: &sqlx::PgPool,
    name: &str,
    author: htui_core::model::UserId,
) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut person = pool.begin().await.expect("the person's transaction");
    sqlx::query(
        "INSERT INTO mcp_server (id, name, transport, command, created_by) \
         VALUES ($1, $2, 'stdio', 'person-tool', $3)",
    )
    .bind(McpServerId::new().as_uuid())
    .bind(name)
    .bind(author.as_uuid())
    .execute(&mut *person)
    .await
    .expect("the person's create");
    person
}

/// Waits until a backend of this test's database waits on another's lock: the seed's write
/// blocked on the person's uncommitted row.
async fn until_a_write_waits(pool: &sqlx::PgPool) {
    for _ in 0..1500 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
              WHERE datname = current_database() AND cardinality(pg_blocking_pids(pid)) > 0",
        )
        .fetch_one(pool)
        .await
        .expect("read pg_stat_activity");
        if waiting > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no seed write waited on the person's row within 30 s");
}

/// The first bundled `(entry, part, server)` that links a row.
fn first_link() -> (String, String, PartServer) {
    bundled()
        .entries
        .iter()
        .find_map(|(key, entry)| {
            entry
                .parts
                .iter()
                .find_map(|part| part.server().map(|server| (key, &part.key, server)))
        })
        .map(|(key, part, server)| (key.clone(), part.clone(), server.clone()))
        .expect("the bundled catalogue links a row")
}

#[tokio::test]
async fn a_person_creating_the_name_mid_seed_leaves_the_part_blocked() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let (entry, part, server) = first_link();
    // Back to a database that owes the one link: the link, its row, nothing else.
    let owned: uuid::Uuid =
        sqlx::query_scalar("SELECT mcp_server_id FROM bundle_part WHERE entry = $1 AND part = $2")
            .bind(&entry)
            .bind(&part)
            .fetch_one(&db.pool)
            .await
            .expect("the seed linked the part");
    sqlx::query("DELETE FROM bundle_part WHERE entry = $1 AND part = $2")
        .bind(&entry)
        .bind(&part)
        .execute(&db.pool)
        .await
        .expect("drop the link");
    sqlx::query("DELETE FROM mcp_server WHERE id = $1")
        .bind(owned)
        .execute(&db.pool)
        .await
        .expect("drop its row");
    let before = raw_rows(&db.pool).await;
    let author = db.store.this_user();

    // The seed plans the create on a name no committed row holds, then its insert waits on the
    // person's index entry and loses when the person commits.
    let person = a_person_takes(&db.pool, &server.name, author).await;
    let (report, ()) = tokio::join!(db.store.seed_bundles(bundled(), author), async {
        until_a_write_waits(&db.pool).await;
        person.commit().await.expect("the person commits");
    });
    let report = report.expect("a lost create never fails the seed");

    assert_eq!(
        report.blocked,
        [BlockedPart {
            entry: entry.clone(),
            part: part.clone(),
            server: server.name.clone(),
        }],
        "the second pass sees the person's row and reports the part blocked: {report:?}"
    );
    assert!(report.linked.is_empty(), "nothing linked: {report:?}");
    assert_eq!(
        raw_rows(&db.pool).await,
        before,
        "the seed wrote nothing: no entry or owned row moved"
    );
    let holders: Vec<String> = sqlx::query_scalar("SELECT command FROM mcp_server WHERE name = $1")
        .bind(&server.name)
        .fetch_all(&db.pool)
        .await
        .expect("read the name's holder");
    assert_eq!(holders, ["person-tool"], "the person's row keeps the name");
    assert_eq!(
        common::count(&db.pool, "bundle_part").await,
        bundled_links().len() as i64 - 1,
        "the part stays unlinked"
    );

    db.drop_db().await;
}

#[tokio::test]
async fn a_person_creating_the_new_name_mid_rename_leaves_the_rename_blocked() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let (entry, part, server) = first_link();
    // A newer catalogue of the one entry, its server renamed.
    let mut catalogue = bundled().clone();
    catalogue.revision += 1;
    catalogue.entries.retain(|key, _| *key == entry);
    let renamed = "seed-race-renamed".to_owned();
    for each in &mut catalogue.entries.get_mut(&entry).expect("the entry").parts {
        if each.key == part
            && let BundlePartKind::McpServer { server } = &mut each.kind
        {
            server.name.clone_from(&renamed);
        }
    }
    let before = raw_rows(&db.pool).await;
    let author = db.store.this_user();

    // The seed plans the rename into a name no committed row holds, then its update waits on the
    // person's index entry and loses when the person commits.
    let person = a_person_takes(&db.pool, &renamed, author).await;
    let (report, ()) = tokio::join!(db.store.seed_bundles(&catalogue, author), async {
        until_a_write_waits(&db.pool).await;
        person.commit().await.expect("the person commits");
    });
    let report = report.expect("a lost rename never fails the seed");

    assert_eq!(
        report.blocked,
        [BlockedPart {
            entry: entry.clone(),
            part: part.clone(),
            server: renamed.clone(),
        }],
        "the second pass sees the person's row and reports the rename blocked: {report:?}"
    );
    assert!(report.updated.is_empty(), "nothing rewritten: {report:?}");
    assert_eq!(
        raw_rows(&db.pool).await,
        before,
        "the seed wrote nothing: the owned row keeps its name and the entry its revision"
    );
    let linked: Vec<String> = sqlx::query_scalar(
        "SELECT s.name FROM bundle_part p JOIN mcp_server s ON s.id = p.mcp_server_id \
          WHERE p.entry = $1 AND p.part = $2",
    )
    .bind(&entry)
    .bind(&part)
    .fetch_all(&db.pool)
    .await
    .expect("read the link");
    assert_eq!(linked, [server.name], "the link keeps its row");

    db.drop_db().await;
}
