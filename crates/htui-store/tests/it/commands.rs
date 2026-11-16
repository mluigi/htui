//! MOD-127 M3 T3 (D3, D5, D6): the `command` registry and its `toolbox_binding` rows, on a real
//! server.
//!
//! `0043_command_env_preset.sql` adds the table, widens `toolbox_binding.kind` and adds the entry
//! shape check. What `MemStore` cannot show is that Postgres agrees with it: the same commands
//! attached at the same levels resolve to the same step list through `model::resolve_commands`,
//! the constraints refuse the rows the model's rules rule out under their own names, and an attach
//! and a delete that meet do not leave a binding naming a deleted command. The conformance cases
//! (`pg_conformance`) cover the writers.
//!
//! Raw inserts are `sqlx::query`, unchecked, so the file adds nothing to `.sqlx`. With
//! `HTUI_TEST_DATABASE_URL` unset each case prints `common::SKIP` and passes.
#![cfg(feature = "demo")]

use htui_store::testkit as common;

use htui_core::fixtures::ids;
use htui_core::model::{
    Activation, Attachment, BindingChange, BindingKey, BindingLevel, BindingRef, BoundCommand,
    Command, CommandId, ItemKindId, NewCommand, PhaseId, ProjectId, ResolveScope, WorkspaceId,
};
use htui_core::store::{MemStore, StoreError, WriteStore};
use sqlx::postgres::{PgPool, PgQueryResult};
use std::time::Duration;
use uuid::Uuid;

/// A command request with a fresh id and a body of two lines.
fn command(name: &str) -> NewCommand {
    NewCommand {
        id: CommandId::new(),
        name: name.to_owned(),
        description: format!("the {name} command"),
        body: format!("Run the {name} step.\nReport what it found."),
        created_by: ids::USER,
    }
}

/// One attachment to plant: the command's name, its key's four scope parts and its activation.
type Plant = (
    &'static str,
    Option<WorkspaceId>,
    Option<ProjectId>,
    Option<ItemKindId>,
    Option<PhaseId>,
    Activation,
);

/// The attachments of the table: each command at the levels the cases below resolve.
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
async fn fill<S: WriteStore>(store: &S, requests: &[NewCommand]) -> Vec<Command> {
    let mut made = Vec::new();
    for request in requests {
        made.push(
            store
                .create_command(request.clone())
                .await
                .expect("create a command"),
        );
    }
    for (name, workspace, project, item_kind, phase, activation) in plants() {
        let command = made
            .iter()
            .find(|row| row.name == name)
            .unwrap_or_else(|| panic!("`{name}` is one of the five"));
        let key = BindingKey {
            target: BindingRef::Command(command.id),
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
fn names(bound: &[BoundCommand]) -> Vec<(&str, BindingLevel, Activation, bool)> {
    bound
        .iter()
        .map(|row| {
            (
                row.command.name.as_str(),
                row.level,
                row.activation,
                row.active,
            )
        })
        .collect()
}

/// One row of the resolution table: what is reached, and the step list it resolves to.
type Expected = Vec<(&'static str, BindingLevel, Activation, bool)>;

/// D6 on both stores: per command the most specific attachment wins whole, an `off` winner is
/// returned inactive, an unattached command and a level the scope does not reach never appear,
/// and the list is ordered by name bytes. The fixed table spans all five levels, and no command
/// attachment reads back as a server.
#[tokio::test(flavor = "multi_thread")]
async fn bound_commands_resolves_all_five_levels() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let requests: Vec<NewCommand> = ["alpha", "beta", "gamma", "delta", "epsilon"]
        .into_iter()
        .map(command)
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
        let pg = db.store.bound_commands(scope).await.expect("PgStore");
        let mem_rows = mem.bound_commands(scope).await.expect("MemStore");
        assert_eq!(names(&pg), expected, "PgStore resolves {what}");
        assert_eq!(names(&mem_rows), expected, "MemStore resolves {what}");
        // The records come back whole and equal to what each store was given.
        for (rows, made) in [(&pg, &pg_made), (&mem_rows, &mem_made)] {
            for row in rows {
                let stored = made
                    .iter()
                    .find(|command| command.id == row.command.id)
                    .expect("a resolved command was created");
                assert_eq!(&row.command, stored, "{what}: the record as stored");
            }
        }
        assert!(
            db.store
                .bound_mcp_servers(scope)
                .await
                .expect("PgStore servers")
                .is_empty(),
            "{what}: a command attachment is no server"
        );
    }
}

/// A command's body keeps its lines and its non-ASCII text, and the list is in name byte order;
/// Postgres and Memory read the same row.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_round_trips_in_order_on_both_stores() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let mem = MemStore::demo();
    let mut wide = command("wide");
    wide.body = "  Indented first line.\n\n- naïve café\n\ttabbed\n".to_owned();
    for request in [command("tidy"), wide, command("a-b")] {
        let pg = db
            .store
            .create_command(request.clone())
            .await
            .expect("Pg create");
        let mem_row = mem
            .create_command(request.clone())
            .await
            .expect("Mem create");
        assert_eq!(
            (&pg.name, &pg.description, &pg.body),
            (&request.name, &request.description, &request.body),
            "Postgres keeps the text as given"
        );
        assert_eq!(
            (&pg.name, &pg.description, &pg.body),
            (&mem_row.name, &mem_row.description, &mem_row.body),
            "both stores read one row"
        );
    }
    let listed = db.store.commands().await.expect("Pg list");
    assert_eq!(
        listed
            .iter()
            .map(|row| row.name.as_str())
            .collect::<Vec<_>>(),
        ["a-b", "tidy", "wide"],
        "name byte order"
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

/// Plants a `command` row, raw, so the constraint answers instead of the writer's rule.
async fn plant_command(
    pool: &PgPool,
    name: &str,
    body: &str,
) -> Result<PgQueryResult, sqlx::Error> {
    sqlx::query("INSERT INTO command (id, name, body, created_by) VALUES ($1, $2, $3, $4)")
        .bind(CommandId::new().as_uuid())
        .bind(name)
        .bind(body)
        .bind(ids::USER.as_uuid())
        .execute(pool)
        .await
}

/// Inserts a raw global `toolbox_binding` row of `kind`.
async fn plant_binding(
    pool: &PgPool,
    kind: &str,
    ref_id: Uuid,
    pinned: Option<i32>,
    activation: &str,
    globs: &[&str],
) -> Result<PgQueryResult, sqlx::Error> {
    sqlx::query(
        "INSERT INTO toolbox_binding (kind, ref_id, pinned_version, activation, globs) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(kind)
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

/// The CHECKs refuse what the model's rules rule out, each under its own name (`0043`) on
/// Postgres 18: a blank body, a taken name, a fifth `kind`, and a `command` attachment that pins,
/// globs or has `glob` activation; the shapes that are allowed insert, and a skill row keeps its
/// pin and globs.
#[tokio::test(flavor = "multi_thread")]
async fn the_checks_refuse_what_the_rules_refuse() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let pool = &db.pool;
    for (what, name, body, refused_by) in [
        ("an empty body", "empty", "", "command_body_check"),
        (
            "a body of whitespace",
            "blank",
            " \n\t ",
            "command_body_check",
        ),
    ] {
        assert_eq!(
            constraint(plant_command(pool, name, body).await),
            refused_by,
            "{what}"
        );
    }
    plant_command(pool, "kept", "Do it.")
        .await
        .expect("a command with a body inserts");
    assert_eq!(
        constraint(plant_command(pool, "kept", "Again.").await),
        "command_name_key",
        "a taken name"
    );

    let command = CommandId::new().as_uuid();
    let none: &[&str] = &[];
    let glob: &[&str] = &["**/*.rs"];
    for (what, kind, pinned, activation, globs, name) in [
        (
            "a fifth kind",
            "persona",
            None,
            "always",
            none,
            "toolbox_binding_kind_check",
        ),
        (
            "a pinned command",
            "command",
            Some(1),
            "always",
            none,
            "toolbox_binding_entry_shape",
        ),
        (
            "a glob command",
            "command",
            None,
            "glob",
            glob,
            "toolbox_binding_entry_shape",
        ),
        (
            "globs under always",
            "command",
            None,
            "always",
            glob,
            "toolbox_binding_entry_shape",
        ),
    ] {
        assert_eq!(
            constraint(plant_binding(pool, kind, command, pinned, activation, globs).await),
            name,
            "{what}"
        );
    }
    assert_eq!(
        constraint(
            sqlx::query(
                "INSERT INTO toolbox_binding (kind, ref_id, activation, languages) \
                 VALUES ('command', $1, 'off', ARRAY['rust'])",
            )
            .bind(command)
            .execute(pool)
            .await
        ),
        "toolbox_binding_entry_shape",
        "languages under off"
    );
    plant_binding(pool, "command", command, None, "off", none)
        .await
        .expect("an off command inserts");
    plant_binding(pool, "command", Uuid::now_v7(), None, "always", none)
        .await
        .expect("an always command inserts");
    // A skill row keeps its pins and globs: the shape check is for the new kinds only.
    plant_binding(pool, "skill", Uuid::now_v7(), Some(2), "glob", glob)
        .await
        .expect("a pinned glob skill row inserts");
}

/// The global `always` attachment of `command`.
fn global_attach(command: CommandId) -> (BindingKey, BindingChange) {
    (
        BindingKey::global(BindingRef::Command(command)),
        BindingChange::Attach(Attachment {
            pinned_version: None,
            position: 0,
            activation: Activation::Always,
            globs: Vec::new(),
            languages: Vec::new(),
        }),
    )
}

/// How many `toolbox_binding` rows name `command`.
async fn rows_naming(pool: &PgPool, command: CommandId) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM toolbox_binding WHERE ref_id = $1")
        .bind(command.as_uuid())
        .fetch_one(pool)
        .await
        .expect("count the rows")
}

/// Whether `err` is the not-found of a command.
fn is_command_not_found(err: &StoreError) -> bool {
    matches!(
        err,
        StoreError::NotFound {
            entity: "command",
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
        .create_command(command("gone"))
        .await
        .expect("create");
    db.store.delete_command(made.id).await.expect("delete");
    let (key, change) = global_attach(made.id);
    let err = db
        .store
        .set_skill_binding(key, None, change)
        .await
        .expect_err("the command is gone");
    assert!(is_command_not_found(&err), "{err}");
    assert_eq!(rows_naming(&db.pool, made.id).await, 0);
}

/// The second interleaving: a delete is in flight (the command row deleted, not committed) when
/// the attach starts. The attach must wait on the command row, not read the old row and insert
/// beside the delete; after the delete commits it is refused, and no binding row names the
/// command. The wait is asserted, not assumed.
#[tokio::test(flavor = "multi_thread")]
async fn an_attach_that_meets_a_delete_in_flight_waits_and_is_refused() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let made = db
        .store
        .create_command(command("racing"))
        .await
        .expect("create");

    // The delete, spelled as `delete_command` does: the command first, its attachments second.
    let mut tx = db.pool.begin().await.expect("begin the delete");
    sqlx::query("DELETE FROM command WHERE id = $1")
        .bind(made.id.as_uuid())
        .execute(&mut *tx)
        .await
        .expect("delete the command row");

    let store = db.store.clone();
    let (key, change) = global_attach(made.id);
    let mut attach = tokio::spawn(async move { store.set_skill_binding(key, None, change).await });
    assert!(
        tokio::time::timeout(Duration::from_millis(500), &mut attach)
            .await
            .is_err(),
        "the attach must wait for the delete that holds the command row"
    );

    sqlx::query("DELETE FROM toolbox_binding WHERE kind = 'command' AND ref_id = $1")
        .bind(made.id.as_uuid())
        .execute(&mut *tx)
        .await
        .expect("delete the attachments");
    tx.commit().await.expect("commit the delete");

    let err = attach
        .await
        .expect("the attach task")
        .expect_err("the command is gone");
    assert!(is_command_not_found(&err), "{err}");
    assert_eq!(
        rows_naming(&db.pool, made.id).await,
        0,
        "no binding row names a deleted command"
    );
}

/// The other order: an attach is in flight (it holds the command row key-shared and has inserted
/// its binding, not committed) when `delete_command` runs. The delete waits on the command row,
/// then removes the binding the attach wrote, so no orphan row remains and the count includes it.
/// The attach transaction is raw: it takes the lock the store's attach takes.
#[tokio::test(flavor = "multi_thread")]
async fn a_delete_that_meets_an_attach_in_flight_waits_and_removes_its_row() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let made = db
        .store
        .create_command(command("racing"))
        .await
        .expect("create");

    let mut tx = db.pool.begin().await.expect("begin the attach");
    sqlx::query("SELECT 1 FROM command WHERE id = $1 FOR KEY SHARE")
        .bind(made.id.as_uuid())
        .fetch_one(&mut *tx)
        .await
        .expect("lock the command row");
    sqlx::query(
        "INSERT INTO toolbox_binding (kind, ref_id, activation) VALUES ('command', $1, 'always')",
    )
    .bind(made.id.as_uuid())
    .execute(&mut *tx)
    .await
    .expect("insert the binding");

    let store = db.store.clone();
    let id = made.id;
    let mut delete = tokio::spawn(async move { store.delete_command(id).await });
    assert!(
        tokio::time::timeout(Duration::from_millis(500), &mut delete)
            .await
            .is_err(),
        "the delete must wait for the attach that holds the command row"
    );
    tx.commit().await.expect("commit the attach");

    let removed = delete.await.expect("the delete task").expect("delete");
    assert_eq!(removed, 1, "the delete removed the attach's row");
    assert_eq!(rows_naming(&db.pool, made.id).await, 0);
}
