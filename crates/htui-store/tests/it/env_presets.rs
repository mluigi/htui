//! MOD-127 M3 T4 (D4, D5, D6): the `env_preset` registry and its `toolbox_binding` rows, on a real
//! server.
//!
//! `0044_command_env_preset.sql` adds the table and the entry shape check. What `MemStore` cannot
//! show is that Postgres agrees with it: the same presets attached at the same levels resolve to
//! the same step list through `model::resolve_env_presets`, the entries `JSONB` keeps their order
//! and holds a secret by its name, the constraints refuse the rows the model's rules rule out
//! under their own names, and an attach and a delete that meet do not leave a binding naming a
//! deleted preset. The conformance cases (`pg_conformance`) cover the writers.
//!
//! Raw inserts are `sqlx::query`, unchecked, so the file adds nothing to `.sqlx`. With
//! `HTUI_TEST_DATABASE_URL` unset each case prints `common::SKIP` and passes.
#![cfg(feature = "demo")]

use htui_store::testkit as common;

use htui_core::fixtures::ids;
use htui_core::model::{
    Activation, Attachment, BindingChange, BindingKey, BindingLevel, BindingRef, BoundEnvPreset,
    EnvPreset, EnvPresetId, EnvValue, ItemKindId, NewEnvPreset, PhaseId, ProjectId, ResolveScope,
    WorkspaceId,
};
use htui_core::store::{MemStore, StoreError, WriteStore};
use serde_json::{Value, json};
use sqlx::postgres::{PgPool, PgQueryResult};
use std::time::Duration;
use uuid::Uuid;

/// A literal entry.
fn literal(key: &str, value: &str) -> (String, EnvValue) {
    (key.to_owned(), EnvValue::Literal(value.to_owned()))
}

/// An entry that names a project secret.
fn secret(key: &str, name: &str) -> (String, EnvValue) {
    (key.to_owned(), EnvValue::Secret(name.to_owned()))
}

/// A preset request with a fresh id and two entries, one of them a secret reference.
fn preset(name: &str) -> NewEnvPreset {
    NewEnvPreset {
        id: EnvPresetId::new(),
        name: name.to_owned(),
        description: format!("the {name} preset"),
        entries: vec![
            literal("RUST_LOG", name),
            secret("DEPLOY_TOKEN", &format!("{name}-token")),
        ],
        created_by: ids::USER,
    }
}

/// One attachment to plant: the preset's name, its key's four scope parts and its activation.
type Plant = (
    &'static str,
    Option<WorkspaceId>,
    Option<ProjectId>,
    Option<ItemKindId>,
    Option<PhaseId>,
    Activation,
);

/// The attachments of the table: each preset at the levels the cases below resolve.
fn plants() -> Vec<Plant> {
    let project = Some(ids::PROJECT_HTUI);
    vec![
        ("alpha", None, None, None, None, Activation::Always),
        (
            "alpha",
            Some(ids::WORKSPACE_PLATFORM),
            None,
            None,
            None,
            Activation::Off,
        ),
        ("beta", None, project, None, None, Activation::Always),
        (
            "beta",
            None,
            project,
            None,
            Some(ids::PHASE_HTUI_IMPLEMENT),
            Activation::Off,
        ),
        ("gamma", None, None, None, None, Activation::Off),
        (
            "gamma",
            None,
            project,
            Some(ids::KIND_HTUI_FEAT),
            None,
            Activation::Always,
        ),
        (
            "delta",
            None,
            project,
            None,
            Some(ids::PHASE_HTUI_IMPLEMENT),
            Activation::Always,
        ),
    ]
}

/// Creates `requests` in `store` and plants [`plants`]; `epsilon` stays unattached.
async fn fill<S: WriteStore>(store: &S, requests: &[NewEnvPreset]) -> Vec<EnvPreset> {
    let mut made = Vec::new();
    for request in requests {
        made.push(
            store
                .create_env_preset(request.clone())
                .await
                .expect("create an env preset"),
        );
    }
    for (name, workspace, project, item_kind, phase, activation) in plants() {
        let preset = made
            .iter()
            .find(|row| row.name == name)
            .unwrap_or_else(|| panic!("`{name}` is one of the five"));
        let key = BindingKey {
            target: BindingRef::EnvPreset(preset.id),
            workspace,
            project,
            item_kind,
            phase,
        };
        store
            .set_skill_binding(
                key,
                None,
                BindingChange::Attach(Attachment {
                    pinned_version: None,
                    position: 0,
                    activation,
                    globs: Vec::new(),
                    languages: Vec::new(),
                }),
            )
            .await
            .unwrap_or_else(|err| panic!("attach {name}: {err}"));
    }
    made
}

/// A resolved step list as `(name, level, activation, active)`.
fn names(bound: &[BoundEnvPreset]) -> Vec<(&str, BindingLevel, Activation, bool)> {
    bound
        .iter()
        .map(|row| {
            (
                row.preset.name.as_str(),
                row.level,
                row.activation,
                row.active,
            )
        })
        .collect()
}

/// One row of the resolution table: what is reached, and the step list it resolves to.
type Expected = Vec<(&'static str, BindingLevel, Activation, bool)>;

/// D6 on both stores: per preset the most specific attachment wins whole, an `off` winner is
/// returned inactive, an unattached preset and a level the scope does not reach never appear, and
/// the list is ordered by name bytes. The fixed table spans all five levels, and no preset
/// attachment reads back as a server or a command.
#[tokio::test(flavor = "multi_thread")]
async fn bound_env_presets_resolves_all_five_levels() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let requests: Vec<NewEnvPreset> = ["alpha", "beta", "gamma", "delta", "epsilon"]
        .into_iter()
        .map(preset)
        .collect();
    let mem = MemStore::demo();
    let pg_made = fill(&db.store, &requests).await;
    let mem_made = fill(&mem, &requests).await;

    use Activation::{Always, Off};
    use BindingLevel::{Global, ItemKind, Phase, Project, Workspace};
    let full = ResolveScope {
        workspace: Some(ids::WORKSPACE_PLATFORM),
        project: ids::PROJECT_HTUI,
        item_kind: Some(ids::KIND_HTUI_FEAT),
        phase: Some(ids::PHASE_HTUI_IMPLEMENT),
    };
    let table: [(&str, ResolveScope, Expected); 5] = [
        (
            "every level reached",
            full,
            vec![
                ("alpha", Workspace, Off, false),
                ("beta", Phase, Off, false),
                ("delta", Phase, Always, true),
                ("gamma", ItemKind, Always, true),
            ],
        ),
        (
            "no workspace, item kind or phase",
            ResolveScope::project(ids::PROJECT_HTUI, None),
            vec![
                ("alpha", Global, Always, true),
                ("beta", Project, Always, true),
                ("gamma", Global, Off, false),
            ],
        ),
        (
            "the phase but no item kind",
            ResolveScope::project(ids::PROJECT_HTUI, Some(ids::PHASE_HTUI_IMPLEMENT)),
            vec![
                ("alpha", Global, Always, true),
                ("beta", Phase, Off, false),
                ("delta", Phase, Always, true),
                ("gamma", Global, Off, false),
            ],
        ),
        (
            "another project: only the global rows",
            ResolveScope::project(ids::PROJECT_AGY, None),
            vec![
                ("alpha", Global, Always, true),
                ("gamma", Global, Off, false),
            ],
        ),
        (
            "a workspace over another project",
            ResolveScope {
                workspace: Some(ids::WORKSPACE_PLATFORM),
                project: ids::PROJECT_AGY,
                item_kind: None,
                phase: None,
            },
            vec![
                ("alpha", Workspace, Off, false),
                ("gamma", Global, Off, false),
            ],
        ),
    ];
    for (what, scope, expected) in table {
        let pg = db.store.bound_env_presets(scope).await.expect("PgStore");
        let mem_rows = mem.bound_env_presets(scope).await.expect("MemStore");
        assert_eq!(names(&pg), expected, "PgStore resolves {what}");
        assert_eq!(names(&mem_rows), expected, "MemStore resolves {what}");
        // The records come back whole and equal to what each store was given.
        for (rows, made) in [(&pg, &pg_made), (&mem_rows, &mem_made)] {
            for row in rows {
                let stored = made
                    .iter()
                    .find(|preset| preset.id == row.preset.id)
                    .expect("a resolved preset was created");
                assert_eq!(&row.preset, stored, "{what}: the record as stored");
            }
        }
        assert!(
            db.store
                .bound_mcp_servers(scope)
                .await
                .expect("PgStore servers")
                .is_empty(),
            "{what}: a preset attachment is no server"
        );
        assert!(
            db.store
                .bound_commands(scope)
                .await
                .expect("PgStore commands")
                .is_empty(),
            "{what}: a preset attachment is no command"
        );
    }
}

/// A preset's entries keep their order, their case and their non-ASCII text through `JSONB`, a
/// secret is stored as its name in the `{"secret": ..}` shape the column comment names, and the
/// list is in name byte order; Postgres and Memory read the same row.
#[tokio::test(flavor = "multi_thread")]
async fn an_env_preset_round_trips_in_order_on_both_stores() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let mem = MemStore::demo();
    let mut wide = preset("wide");
    wide.entries = vec![
        literal("ZED_MODE", "fast"),
        secret("DEPLOY_TOKEN", "deploy token"),
        literal("REGION", "eu-west-1"),
        literal("region", "naïve café \"quoted\" \\ $HOME"),
        literal("EMPTY", ""),
    ];
    for request in [preset("tidy"), wide.clone(), preset("a-b")] {
        let pg = db
            .store
            .create_env_preset(request.clone())
            .await
            .expect("Pg create");
        let mem_row = mem
            .create_env_preset(request.clone())
            .await
            .expect("Mem create");
        assert_eq!(
            (&pg.name, &pg.description, &pg.entries),
            (&request.name, &request.description, &request.entries),
            "Postgres keeps the entries as given"
        );
        assert_eq!(
            (&pg.name, &pg.description, &pg.entries),
            (&mem_row.name, &mem_row.description, &mem_row.entries),
            "both stores read one row"
        );
    }
    let listed = db.store.env_presets().await.expect("Pg list");
    assert_eq!(
        listed
            .iter()
            .map(|row| row.name.as_str())
            .collect::<Vec<_>>(),
        ["a-b", "tidy", "wide"],
        "name byte order"
    );
    assert_eq!(
        listed
            .iter()
            .find(|row| row.id == wide.id)
            .map(|row| &row.entries),
        Some(&wide.entries),
        "the list reads the entries in order"
    );
    let raw: Value = sqlx::query_scalar("SELECT entries FROM env_preset WHERE id = $1")
        .bind(wide.id.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the column");
    assert_eq!(
        raw,
        json!([
            ["ZED_MODE", {"literal": "fast"}],
            ["DEPLOY_TOKEN", {"secret": "deploy token"}],
            ["REGION", {"literal": "eu-west-1"}],
            ["region", {"literal": "naïve café \"quoted\" \\ $HOME"}],
            ["EMPTY", {"literal": ""}],
        ]),
        "the column holds ordered pairs, a secret by its name"
    );
}

/// The constraint a refused statement names.
fn constraint(result: Result<PgQueryResult, sqlx::Error>) -> String {
    let err = result.expect_err("the statement must be refused");
    err.as_database_error()
        .and_then(|db| db.constraint())
        .unwrap_or_else(|| panic!("a constraint violation, got {err}"))
        .to_owned()
}

/// Plants an `env_preset` row, raw, so the constraint answers instead of the writer's rule.
async fn plant_preset(
    pool: &PgPool,
    name: &str,
    entries: Value,
) -> Result<PgQueryResult, sqlx::Error> {
    sqlx::query("INSERT INTO env_preset (id, name, entries, created_by) VALUES ($1, $2, $3, $4)")
        .bind(EnvPresetId::new().as_uuid())
        .bind(name)
        .bind(entries)
        .bind(ids::USER.as_uuid())
        .execute(pool)
        .await
}

/// Inserts a raw global `env_preset` `toolbox_binding` row.
async fn plant_binding(
    pool: &PgPool,
    ref_id: Uuid,
    pinned: Option<i32>,
    activation: &str,
    globs: &[&str],
) -> Result<PgQueryResult, sqlx::Error> {
    sqlx::query(
        "INSERT INTO toolbox_binding (kind, ref_id, pinned_version, activation, globs) \
         VALUES ('env_preset', $1, $2, $3, $4)",
    )
    .bind(ref_id)
    .bind(pinned)
    .bind(activation)
    .bind(
        globs
            .iter()
            .map(|glob| (*glob).to_owned())
            .collect::<Vec<String>>(),
    )
    .execute(pool)
    .await
}

/// The CHECKs refuse what the model's rules rule out, each under its own name (`0044`) on
/// Postgres 18: an empty entry list, a taken name, and an `env_preset` attachment that pins, globs
/// or has `glob` activation; the shapes that are allowed insert.
#[tokio::test(flavor = "multi_thread")]
async fn the_checks_refuse_what_the_rules_refuse() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let pool = &db.pool;
    assert_eq!(
        constraint(plant_preset(pool, "empty", json!([])).await),
        "env_preset_entries_check",
        "an empty entry list"
    );
    plant_preset(pool, "kept", json!([["REGION", {"literal": "eu"}]]))
        .await
        .expect("a preset with an entry inserts");
    assert_eq!(
        constraint(plant_preset(pool, "kept", json!([["REGION", {"literal": "us"}]])).await),
        "env_preset_name_key",
        "a taken name"
    );

    let preset = EnvPresetId::new().as_uuid();
    let none: &[&str] = &[];
    let glob: &[&str] = &["**/*.rs"];
    for (what, pinned, activation, globs) in [
        ("a pinned preset", Some(1), "always", none),
        ("a glob preset", None, "glob", glob),
        ("globs under always", None, "always", glob),
    ] {
        assert_eq!(
            constraint(plant_binding(pool, preset, pinned, activation, globs).await),
            "toolbox_binding_entry_shape",
            "{what}"
        );
    }
    assert_eq!(
        constraint(
            sqlx::query(
                "INSERT INTO toolbox_binding (kind, ref_id, activation, languages) \
                 VALUES ('env_preset', $1, 'off', ARRAY['rust'])",
            )
            .bind(preset)
            .execute(pool)
            .await
        ),
        "toolbox_binding_entry_shape",
        "languages under off"
    );
    plant_binding(pool, preset, None, "off", none)
        .await
        .expect("an off preset inserts");
    plant_binding(pool, Uuid::now_v7(), None, "always", none)
        .await
        .expect("an always preset inserts");
}

/// The global `always` attachment of `preset`.
fn global_attach(preset: EnvPresetId) -> (BindingKey, BindingChange) {
    (
        BindingKey::global(BindingRef::EnvPreset(preset)),
        BindingChange::Attach(Attachment {
            pinned_version: None,
            position: 0,
            activation: Activation::Always,
            globs: Vec::new(),
            languages: Vec::new(),
        }),
    )
}

/// How many `toolbox_binding` rows name `preset`.
async fn rows_naming(pool: &PgPool, preset: EnvPresetId) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM toolbox_binding WHERE ref_id = $1")
        .bind(preset.as_uuid())
        .fetch_one(pool)
        .await
        .expect("count the rows")
}

/// Whether `err` is the not-found of an env preset.
fn is_preset_not_found(err: &StoreError) -> bool {
    matches!(
        err,
        StoreError::NotFound {
            entity: "env_preset",
            ..
        }
    )
}

/// The first interleaving of an attach and a delete: a delete that committed before the attach
/// leaves the attach the not-found sentence, and no row.
#[tokio::test(flavor = "multi_thread")]
async fn an_attach_after_a_committed_delete_is_refused_and_leaves_no_row() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let made = db
        .store
        .create_env_preset(preset("gone"))
        .await
        .expect("create");
    db.store.delete_env_preset(made.id).await.expect("delete");
    let (key, change) = global_attach(made.id);
    let err = db
        .store
        .set_skill_binding(key, None, change)
        .await
        .expect_err("the preset is gone");
    assert!(is_preset_not_found(&err), "{err}");
    assert_eq!(rows_naming(&db.pool, made.id).await, 0);
}

/// The second interleaving: a delete is in flight (the preset row deleted, not committed) when
/// the attach starts. The attach must wait on the preset row, not read the old row and insert
/// beside the delete; after the delete commits it is refused, and no binding row names the
/// preset. The wait is asserted, not assumed.
#[tokio::test(flavor = "multi_thread")]
async fn an_attach_that_meets_a_delete_in_flight_waits_and_is_refused() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let made = db
        .store
        .create_env_preset(preset("racing"))
        .await
        .expect("create");

    // The delete, spelled as `delete_env_preset` does: the preset first, its attachments second.
    let mut tx = db.pool.begin().await.expect("begin the delete");
    sqlx::query("DELETE FROM env_preset WHERE id = $1")
        .bind(made.id.as_uuid())
        .execute(&mut *tx)
        .await
        .expect("delete the preset row");

    let store = db.store.clone();
    let (key, change) = global_attach(made.id);
    let mut attach = tokio::spawn(async move { store.set_skill_binding(key, None, change).await });
    assert!(
        tokio::time::timeout(Duration::from_millis(500), &mut attach)
            .await
            .is_err(),
        "the attach must wait for the delete that holds the preset row"
    );

    sqlx::query("DELETE FROM toolbox_binding WHERE kind = 'env_preset' AND ref_id = $1")
        .bind(made.id.as_uuid())
        .execute(&mut *tx)
        .await
        .expect("delete the attachments");
    tx.commit().await.expect("commit the delete");

    let err = attach
        .await
        .expect("the attach task")
        .expect_err("the preset is gone");
    assert!(is_preset_not_found(&err), "{err}");
    assert_eq!(
        rows_naming(&db.pool, made.id).await,
        0,
        "no binding row names a deleted preset"
    );
}

/// The other order: an attach is in flight (it holds the preset row key-shared and has inserted
/// its binding, not committed) when `delete_env_preset` runs. The delete waits on the preset row,
/// then removes the binding the attach wrote, so no orphan row remains and the count includes it.
/// The attach transaction is raw: it takes the lock the store's attach takes.
#[tokio::test(flavor = "multi_thread")]
async fn a_delete_that_meets_an_attach_in_flight_waits_and_removes_its_row() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let made = db
        .store
        .create_env_preset(preset("racing"))
        .await
        .expect("create");

    let mut tx = db.pool.begin().await.expect("begin the attach");
    sqlx::query("SELECT 1 FROM env_preset WHERE id = $1 FOR KEY SHARE")
        .bind(made.id.as_uuid())
        .fetch_one(&mut *tx)
        .await
        .expect("lock the preset row");
    sqlx::query(
        "INSERT INTO toolbox_binding (kind, ref_id, activation) \
         VALUES ('env_preset', $1, 'always')",
    )
    .bind(made.id.as_uuid())
    .execute(&mut *tx)
    .await
    .expect("insert the binding");

    let store = db.store.clone();
    let id = made.id;
    let mut delete = tokio::spawn(async move { store.delete_env_preset(id).await });
    assert!(
        tokio::time::timeout(Duration::from_millis(500), &mut delete)
            .await
            .is_err(),
        "the delete must wait for the attach that holds the preset row"
    );
    tx.commit().await.expect("commit the attach");

    let removed = delete.await.expect("the delete task").expect("delete");
    assert_eq!(removed, 1, "the delete removed the attach's row");
    assert_eq!(rows_naming(&db.pool, made.id).await, 0);
}
