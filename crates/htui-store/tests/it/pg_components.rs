//! MOD-117 M2's workspace components store (`htui_core::store::ComponentStore`, plan D2-D7) over
//! Postgres: the `COMPONENT_CASES` against `PgStore`, then what only Postgres shows (two adds
//! racing for one port, a workspace delete racing an add, a row or a kind a newer htui wrote) and
//! the `Writer`'s forwarding.
//!
//! Each conformance case gets its own demo database: every case writes, and the cases read the
//! demo fixture with the bundled catalogue seeded at connect.

use htui_core::fixtures::ids;
use htui_core::model::{
    COMPONENT_SPEC_FORMAT, ComponentId, ComponentKind, ComponentPort, NewComponent, NewWorkspace,
    ProjectUse, WorkspaceId, WorkspaceProject,
};
use htui_core::store::component::conformance::{COMPONENT_CASES, run_component_case};
use htui_core::store::{
    ComponentKindStore, ComponentStore, MemStore, StoreError, WriteStore,
    component_kind_from_newer_htui, component_port_taken, project_not_in_workspace,
};
use htui_store::Writer;
use htui_store::pg::PgStore;
use htui_store::testkit as common;

#[tokio::test]
async fn component_cases_pass_on_pg() {
    for name in COMPONENT_CASES {
        let Some(db) = Box::pin(common::demo_db()).await else {
            return; // `common` printed the skip line already.
        };
        println!("component case {name}");
        Box::pin(run_component_case(name, &db.store)).await;
        db.drop_db().await;
    }
}

async fn kind<S: ComponentKindStore>(store: &S, slug: &str) -> ComponentKind {
    store
        .component_kinds()
        .await
        .expect("component_kinds")
        .into_iter()
        .find(|row| row.slug == slug)
        .unwrap_or_else(|| panic!("`{slug}` is seeded"))
}

/// A one-container component `name` of `kind` (its first container's ports, the first on `host`
/// and each next one above it) in `workspace`.
fn new_of(
    kind: &ComponentKind,
    workspace: WorkspaceId,
    project: Option<htui_core::model::ProjectId>,
    name: &str,
    host: u16,
) -> NewComponent {
    let container = &kind.spec.containers[0];
    NewComponent {
        id: ComponentId::new(),
        workspace_id: workspace,
        project_id: project,
        name: name.to_owned(),
        kind_id: kind.id,
        version: kind.spec.default_version.clone(),
        containers: vec![container.key.clone()],
        services: kind
            .spec
            .services
            .as_ref()
            .map(|services| services.defaults.clone())
            .unwrap_or_default(),
        ports: container
            .ports
            .iter()
            .zip(host..)
            .map(|(port, host)| ComponentPort {
                container: container.key.clone(),
                port: port.name.clone(),
                host,
            })
            .collect(),
    }
}

/// Plan D5: the advisory lock serialises two adds, so the second sees the first's port.
#[tokio::test]
async fn two_adds_at_once_never_share_a_port() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a second pool")
        .store;
    let redis = kind(&db.store, "redis").await;
    for round in 0..5_u16 {
        let host = 16_000 + round;
        let (a, b) = tokio::join!(
            db.store.add_component(new_of(
                &redis,
                ids::WORKSPACE_PLATFORM,
                None,
                &format!("one-{round}"),
                host,
            )),
            other.add_component(new_of(
                &redis,
                ids::WORKSPACE_GRAPHICS,
                None,
                &format!("two-{round}"),
                host,
            )),
        );
        match (a, b) {
            (Ok(_), Err(refused)) => assert_eq!(
                refused,
                StoreError::Constraint(component_port_taken(
                    host,
                    &format!("`one-{round}` of platform")
                )),
                "round {round}"
            ),
            (Err(refused), Ok(_)) => assert_eq!(
                refused,
                StoreError::Constraint(component_port_taken(
                    host,
                    &format!("`two-{round}` of graphics")
                )),
                "round {round}"
            ),
            other => panic!("round {round}: exactly one add lands, got {other:?}"),
        }
    }
    let ports = db
        .store
        .component_host_ports()
        .await
        .expect("component_host_ports");
    assert_eq!(ports.len(), 5, "one row per round: {ports:?}");

    db.drop_db().await;
}

/// Plan D5: an add takes an advisory lock, not a table lock, so a workspace delete's cascade and
/// an add in the same workspace never wait on each other in a cycle (`40P01`).
#[tokio::test]
async fn a_workspace_delete_racing_an_add_never_deadlocks() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a second pool")
        .store;
    let redis = kind(&db.store, "redis").await;
    for round in 0..20_u16 {
        let workspace = WorkspaceId::new();
        db.store
            .create_workspace(NewWorkspace {
                id: workspace,
                slug: format!("race-{round}"),
                name: format!("Race {round}"),
                description: String::new(),
                created_by: ids::USER,
            })
            .await
            .expect("create_workspace");
        db.store
            .upsert_workspace_project(&WorkspaceProject {
                workspace_id: workspace,
                project_id: ids::PROJECT_AGY,
                position: 0,
            })
            .await
            .expect("link agy");
        db.store
            .add_component(new_of(&redis, workspace, None, "cache", 20_000 + round * 2))
            .await
            .expect("a component the delete cascades into");
        let (deleted, added) = tokio::join!(
            db.store.delete_workspace(workspace),
            other.add_component(new_of(
                &redis,
                workspace,
                Some(ids::PROJECT_AGY),
                "only",
                20_001 + round * 2,
            )),
        );
        deleted.unwrap_or_else(|err| panic!("round {round}: the delete fails: {err:?}"));
        if let Err(err) = added {
            let text = format!("{err:?}");
            assert!(
                !text.contains("deadlock") && !text.contains("40P01"),
                "round {round}: {text}"
            );
            assert!(
                err == StoreError::NotFound {
                    entity: "workspace",
                    id: workspace.to_string(),
                } || err
                    == StoreError::Constraint(project_not_in_workspace(
                        "agy",
                        &format!("race-{round}"),
                    )),
                "round {round}: the add loses to the delete as NotFound(workspace) or \
                 project_not_in_workspace, got {err:?}"
            );
        }
        assert_eq!(
            db.store.workspace_components(workspace).await.err(),
            Some(StoreError::NotFound {
                entity: "workspace",
                id: workspace.to_string(),
            }),
            "round {round}: the workspace went"
        );
    }
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM component")
        .fetch_one(&db.pool)
        .await
        .expect("count components");
    assert_eq!(left, 0, "every cascade dropped its rows");

    db.drop_db().await;
}

/// Plan D4: a component row a newer htui wrote reads, its unknown fields dropped.
#[tokio::test]
async fn a_row_from_a_newer_htui_reads() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let postgres = kind(&db.store, "postgres").await;
    let added = db
        .store
        .add_component(new_of(&postgres, ids::WORKSPACE_PLATFORM, None, "db", 5432))
        .await
        .expect("add_component");
    let newer_format = i16::try_from(COMPONENT_SPEC_FORMAT + 1).expect("fits");
    sqlx::query(
        "UPDATE component \
            SET spec_format = $1, spec = spec || '{\"from_the_future\": true}' \
          WHERE id = $2",
    )
    .bind(newer_format)
    .bind(added.id.as_uuid())
    .execute(&db.pool)
    .await
    .expect("stamp db as a newer htui's");
    let read = db
        .store
        .workspace_components(ids::WORKSPACE_PLATFORM)
        .await
        .expect("the row reads");
    assert_eq!(read.components.len(), 1);
    let row = &read.components[0];
    assert_eq!(row.spec_format, COMPONENT_SPEC_FORMAT + 1);
    assert_eq!(row.spec, added.spec, "the unknown field is dropped");
    let raw: serde_json::Value = sqlx::query_scalar("SELECT spec FROM component WHERE id = $1")
        .bind(added.id.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the raw spec");
    assert_eq!(raw["from_the_future"], serde_json::json!(true), "stored");

    db.drop_db().await;
}

/// Plan D2: this build does not render a kind it cannot read, so it adds nothing from it.
#[tokio::test]
async fn adding_refuses_a_kind_from_a_newer_htui() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let postgres = kind(&db.store, "postgres").await;
    let newer_format = i16::try_from(COMPONENT_SPEC_FORMAT + 1).expect("fits");
    sqlx::query("UPDATE component_kind SET spec_format = $1 WHERE slug = 'postgres'")
        .bind(newer_format)
        .execute(&db.pool)
        .await
        .expect("stamp postgres as a newer htui's");
    let new = new_of(&postgres, ids::WORKSPACE_PLATFORM, None, "db", 5432);
    assert_eq!(new.refusal(&postgres.spec), None, "otherwise a good row");
    assert_eq!(
        db.store.add_component(new).await,
        Err(StoreError::Constraint(component_kind_from_newer_htui(
            "postgres",
            COMPONENT_SPEC_FORMAT + 1
        )))
    );
    assert_eq!(
        db.store
            .workspace_components(ids::WORKSPACE_PLATFORM)
            .await
            .map(|rows| rows.components),
        Ok(Vec::new()),
        "nothing was written"
    );

    db.drop_db().await;
}

/// Plan D5: the `Writer` forwards every method to its arm, so both arms answer alike.
#[tokio::test]
async fn the_writer_forwards_both_ways() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    for writer in [
        Writer::Online(db.store.clone()),
        Writer::Memory(MemStore::demo()),
    ] {
        let label = writer.label();
        let empty = writer
            .workspace_components(ids::WORKSPACE_PLATFORM)
            .await
            .expect("workspace_components through the writer");
        assert!(empty.components.is_empty(), "{label}");
        assert_eq!(empty.workspace_slug, "platform", "{label}");
        let postgres = kind(&writer, "postgres").await;
        let added = writer
            .add_component(new_of(&postgres, ids::WORKSPACE_PLATFORM, None, "db", 5432))
            .await
            .expect("add through the writer");
        assert_eq!(added.kind_slug, "postgres", "{label}");
        assert_eq!(
            writer.component_host_ports().await,
            Ok(vec![(5432, "`db` of platform".to_owned())]),
            "{label}"
        );
        let own: Vec<ComponentPort> = added
            .ports
            .iter()
            .map(|port| ComponentPort {
                host: port.host + 1,
                ..port.clone()
            })
            .collect();
        let used = writer
            .set_component_use(added.id, ids::PROJECT_AGY, ProjectUse::Own(own.clone()))
            .await
            .expect("set_component_use through the writer");
        assert_eq!(
            used.use_of(added.id, ids::PROJECT_AGY),
            ProjectUse::Own(own),
            "{label}"
        );
        assert_eq!(used.uses[0].instance.as_deref(), Some("agy"), "{label}");
        let removed = writer
            .remove_component(added.id)
            .await
            .expect("remove through the writer");
        assert!(
            removed.components.is_empty() && removed.uses.is_empty(),
            "{label}"
        );
    }

    db.drop_db().await;
}

/// Even if an existing `component_use` row carries a future `updated_at`, an update advances
/// past it (`greatest(now(), component_use.updated_at + interval '1 microsecond')`).
#[tokio::test]
async fn set_component_use_advances_updated_at_past_stored_stamp() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let postgres = kind(&db.store, "postgres").await;
    let added = db
        .store
        .add_component(new_of(&postgres, ids::WORKSPACE_PLATFORM, None, "db", 5432))
        .await
        .expect("add_component");
    let first = db
        .store
        .set_component_use(added.id, ids::PROJECT_AGY, ProjectUse::Unused)
        .await
        .expect("set Unused");
    let first_at = first.uses[0].updated_at;
    let ahead = first_at + chrono::TimeDelta::seconds(10);
    sqlx::query(
        "UPDATE component_use SET updated_at = $1 WHERE component_id = $2 AND project_id = $3",
    )
    .bind(ahead)
    .bind(added.id.as_uuid())
    .bind(ids::PROJECT_AGY.as_uuid())
    .execute(&db.pool)
    .await
    .expect("bump updated_at ahead");
    let own = vec![ComponentPort {
        container: "main".to_owned(),
        port: "db".to_owned(),
        host: 5433,
    }];
    let second = db
        .store
        .set_component_use(added.id, ids::PROJECT_AGY, ProjectUse::Own(own))
        .await
        .expect("set Own");
    let second_at = second.uses[0].updated_at;
    assert!(
        second_at > ahead,
        "updated_at must advance past stored {ahead}, got {second_at}"
    );

    db.drop_db().await;
}

/// Waits up to 2 s for another backend on `pool` to block on a row lock while `handle` runs.
async fn wait_for_lock_waiter<T>(pool: &sqlx::PgPool, handle: &tokio::task::JoinHandle<T>) -> bool {
    for _ in 0..200 {
        if handle.is_finished() {
            return false;
        }
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS( \
                 SELECT 1 FROM pg_stat_activity \
                  WHERE datname = current_database() \
                    AND pid <> pg_backend_pid() \
                    AND state = 'active' \
                    AND wait_event_type = 'Lock' \
             )",
        )
        .fetch_one(pool)
        .await
        .expect("check pg_stat_activity");
        if waiting {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    false
}

/// Plan D2 / S-L1: `add_component` locks the kind row `FOR SHARE`, so a concurrent catalogue
/// update or kind edit cannot change `spec` or `spec_format` between validation and `INSERT ...
/// SELECT`.
#[tokio::test]
async fn adding_locks_the_kind_row_against_a_concurrent_format_bump() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a second pool")
        .store;
    let postgres = kind(&db.store, "postgres").await;
    let mut tx = db.pool.begin().await.expect("begin");
    let newer_format = i16::try_from(COMPONENT_SPEC_FORMAT + 1).expect("fits");
    sqlx::query("UPDATE component_kind SET spec_format = $1 WHERE id = $2")
        .bind(newer_format)
        .bind(postgres.id.as_uuid())
        .execute(&mut *tx)
        .await
        .expect("hold row lock on kind");

    let new = new_of(&postgres, ids::WORKSPACE_PLATFORM, None, "db", 5432);
    let mut handle = tokio::spawn(async move { other.add_component(new).await });

    let locked = wait_for_lock_waiter(&db.pool, &handle).await;
    tx.commit().await.expect("commit kind update");
    let outcome = (&mut handle).await.expect("join add_component");
    assert!(
        locked,
        "add_component must wait FOR SHARE on the locked component_kind row; got {outcome:?}"
    );
    assert_eq!(
        outcome,
        Err(StoreError::Constraint(component_kind_from_newer_htui(
            "postgres",
            COMPONENT_SPEC_FORMAT + 1
        )))
    );
    assert!(
        db.store
            .workspace_components(ids::WORKSPACE_PLATFORM)
            .await
            .expect("workspace_components")
            .components
            .is_empty(),
        "nothing was written"
    );

    db.drop_db().await;
}

/// S-L2: a `23503` FK violation on `component_workspace_id_fkey` maps to `NotFound("workspace")`,
/// matching `MemStore` rather than leaking raw Postgres constraint text.
#[tokio::test]
async fn add_racing_a_workspace_delete_at_insert_answers_not_found() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a second pool")
        .store;
    let postgres = kind(&db.store, "postgres").await;
    let mut tx = db.pool.begin().await.expect("begin");
    sqlx::query("DELETE FROM workspace WHERE id = $1")
        .bind(ids::WORKSPACE_PLATFORM.as_uuid())
        .execute(&mut *tx)
        .await
        .expect("hold delete lock on workspace");

    let new = new_of(&postgres, ids::WORKSPACE_PLATFORM, None, "db", 5432);
    let mut handle = tokio::spawn(async move { other.add_component(new).await });

    let locked = wait_for_lock_waiter(&db.pool, &handle).await;
    tx.commit().await.expect("commit workspace delete");
    let outcome = (&mut handle).await.expect("join add_component");
    assert!(locked, "INSERT should wait on the workspace FK lock");
    assert_eq!(
        outcome,
        Err(StoreError::NotFound {
            entity: "workspace",
            id: ids::WORKSPACE_PLATFORM.to_string(),
        })
    );

    db.drop_db().await;
}

/// S-L2: a `23503` FK violation on `fk_component_use_component` maps to `NotFound("component")`,
/// matching `MemStore` rather than leaking raw Postgres constraint text.
#[tokio::test]
async fn set_use_racing_a_component_remove_at_insert_answers_not_found() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a second pool")
        .store;
    let postgres = kind(&db.store, "postgres").await;
    let added = db
        .store
        .add_component(new_of(&postgres, ids::WORKSPACE_PLATFORM, None, "db", 5432))
        .await
        .expect("add_component");

    let mut tx = db.pool.begin().await.expect("begin");
    sqlx::query("DELETE FROM component WHERE id = $1")
        .bind(added.id.as_uuid())
        .execute(&mut *tx)
        .await
        .expect("hold delete lock on component");

    let mut handle = tokio::spawn(async move {
        other
            .set_component_use(added.id, ids::PROJECT_AGY, ProjectUse::Unused)
            .await
    });

    let locked = wait_for_lock_waiter(&db.pool, &handle).await;
    tx.commit().await.expect("commit component delete");
    let outcome = (&mut handle).await.expect("join set_component_use");
    assert!(locked, "INSERT should wait on the component FK lock");
    assert_eq!(
        outcome,
        Err(StoreError::NotFound {
            entity: "component",
            id: added.id.to_string(),
        })
    );

    db.drop_db().await;
}

/// S-L3: `workspace_components` reads in one `REPEATABLE READ READ ONLY` snapshot, so a writer
/// committing a new component and its use row between the `component` and `component_use` queries
/// never yields a dangling `use` whose component was not read.
#[tokio::test]
async fn workspace_components_reads_in_one_snapshot() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a second pool")
        .store;
    let postgres = kind(&db.store, "postgres").await;
    let redis = kind(&db.store, "redis").await;
    let db_row = db
        .store
        .add_component(new_of(&postgres, ids::WORKSPACE_PLATFORM, None, "db", 5432))
        .await
        .expect("add db");

    // Hold ACCESS EXCLUSIVE on `component_use`: `other.workspace_components` completes its
    // `workspace`, `project` and `component` queries (fixing its snapshot under REPEATABLE READ),
    // then blocks before `SELECT ... FROM component_use`.
    let mut tx = db.pool.begin().await.expect("begin");
    sqlx::query("LOCK TABLE component_use IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await
        .expect("lock component_use");

    let mut handle =
        tokio::spawn(async move { other.workspace_components(ids::WORKSPACE_PLATFORM).await });
    assert!(
        wait_for_lock_waiter(&db.pool, &handle).await,
        "workspace_components should block on component_use"
    );

    let cache_id = ComponentId::new();
    let cache_ports = serde_json::json!([{"container": "main", "port": "redis", "host": 6379}]);
    sqlx::query(
        "INSERT INTO component \
             (id, workspace_id, project_id, name, kind_id, spec, spec_format, version, \
              containers, services, ports) \
         SELECT $1, $2, NULL, 'cache', k.id, k.spec, k.spec_format, '8', \
                ARRAY['main'], '{}', $4 \
           FROM component_kind k WHERE k.id = $3",
    )
    .bind(cache_id.as_uuid())
    .bind(ids::WORKSPACE_PLATFORM.as_uuid())
    .bind(redis.id.as_uuid())
    .bind(cache_ports)
    .execute(&mut *tx)
    .await
    .expect("insert cache");
    sqlx::query(
        "INSERT INTO component_use (component_id, workspace_id, project_id, mode) \
         VALUES ($1, $2, $3, 'none')",
    )
    .bind(cache_id.as_uuid())
    .bind(ids::WORKSPACE_PLATFORM.as_uuid())
    .bind(ids::PROJECT_AGY.as_uuid())
    .execute(&mut *tx)
    .await
    .expect("insert cache use");
    tx.commit().await.expect("commit atomic cache + use");

    let set = (&mut handle)
        .await
        .expect("join workspace_components")
        .expect("workspace_components");
    assert_eq!(set.components, [db_row], "snapshot before tx committed");
    assert!(
        set.uses.is_empty(),
        "must not see a component_use row from after the snapshot: {:?}",
        set.uses
    );

    db.drop_db().await;
}
