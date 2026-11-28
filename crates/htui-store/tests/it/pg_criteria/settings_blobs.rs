//! The `settings_blobs` topic of `pg_criteria`.

use super::*;

/// The fixture box as `PgStore` reads it.
async fn fixture_box_row(store: &PgStore) -> htui_core::model::BoxRow {
    store
        .box_row(ids::BOX)
        .await
        .expect("the box reads back")
        .expect("the fixture box exists")
}

/// A [`BoxEdit`](htui_core::model::BoxEdit) naming only the executor.
fn executor_edit(executor: htui_core::model::Executor) -> htui_core::model::BoxEdit {
    htui_core::model::BoxEdit {
        executor: Some(executor),
        ..htui_core::model::BoxEdit::default()
    }
}

/// MOD-41 plan D10: `edit_box`'s `jsonb_set` writes the `executor` key alone; every other key of
/// the blob, known or not, survives. The `MemStore` half is
/// `edit_box_keeps_every_other_settings_key_in_memory`.
#[tokio::test(flavor = "multi_thread")]
async fn edit_box_keeps_every_other_settings_key() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    plant_box_settings(
        &db.pool,
        &serde_json::json!({"max_concurrent_items": 1, "command_limits": {"verify": 2}, "x": true}),
    )
    .await;
    let token = fixture_box_row(&db.store).await.edit_version;

    let written = db
        .store
        .edit_box(
            ids::BOX,
            token,
            executor_edit(htui_core::model::Executor::Worker),
        )
        .await
        .expect("the edit is answered");
    let CasOutcome::Applied(row) = written else {
        panic!("an executor edit on the current token applies, got {written:?}");
    };
    assert_eq!(
        row.settings,
        serde_json::json!({
            "max_concurrent_items": 1,
            "command_limits": {"verify": 2},
            "x": true,
            "executor": "worker",
        }),
        "all four keys are present"
    );
    assert_eq!(row.edit_version, token + 1, "the edit moves the token");
    assert_eq!(
        fixture_box_row(&db.store).await,
        row,
        "the applied row is what a read answers"
    );

    db.drop_db().await;
}

/// MOD-41 plan D10 (blueprint B-5): a blob that is not a JSON object cannot take the executor
/// key, which `jsonb_set` would answer with `22023`. The edit is
/// `Constraint(BOX_SETTINGS_NOT_AN_OBJECT)` and writes nothing, the token included; a quirks-only
/// edit on the same row still applies. The `MemStore` half is
/// `edit_box_refuses_a_non_object_settings_blob_in_memory`.
#[tokio::test(flavor = "multi_thread")]
async fn edit_box_refuses_a_non_object_settings_blob() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    for blob in [serde_json::json!([]), serde_json::json!("x")] {
        plant_box_settings(&db.pool, &blob).await;
        let before = fixture_box_row(&db.store).await;

        let refused = db
            .store
            .edit_box(
                ids::BOX,
                before.edit_version,
                executor_edit(htui_core::model::Executor::Tui),
            )
            .await;
        match refused {
            Err(htui_core::store::StoreError::Constraint(said)) => {
                assert_eq!(
                    said,
                    htui_core::store::traits::BOX_SETTINGS_NOT_AN_OBJECT,
                    "{blob}"
                )
            }
            other => panic!("{blob}: a non-object blob is a Constraint, got {other:?}"),
        }
        assert_eq!(
            fixture_box_row(&db.store).await,
            before,
            "{blob}: the refused edit wrote nothing, the token included"
        );

        let quirks = db
            .store
            .edit_box(
                ids::BOX,
                before.edit_version,
                htui_core::model::BoxEdit {
                    quirks: Some("no executor named".to_owned()),
                    ..htui_core::model::BoxEdit::default()
                },
            )
            .await
            .expect("the edit is answered");
        let CasOutcome::Applied(row) = quirks else {
            panic!("{blob}: a quirks-only edit applies, got {quirks:?}");
        };
        assert_eq!(row.quirks, "no executor named", "{blob}");
        assert_eq!(row.settings, blob, "{blob}: the blob is left as it was");

        // Precedence (trait doc): `NotFound`, then `Stale`, before the blob's `Constraint`.
        let spent = db
            .store
            .edit_box(
                ids::BOX,
                before.edit_version,
                executor_edit(htui_core::model::Executor::Tui),
            )
            .await;
        assert_eq!(
            spent,
            Ok(CasOutcome::Stale(row.clone())),
            "{blob}: a spent token is Stale before the non-object blob refuses"
        );
        let unknown = BoxId::new();
        match db
            .store
            .edit_box(
                unknown,
                row.edit_version,
                executor_edit(htui_core::model::Executor::Tui),
            )
            .await
        {
            Err(htui_core::store::StoreError::NotFound { entity: "box", id }) => {
                assert_eq!(id, unknown.to_string(), "{blob}");
            }
            other => panic!("{blob}: an unknown box is NotFound, got {other:?}"),
        }
        assert_eq!(
            fixture_box_row(&db.store).await,
            row,
            "{blob}: neither refusal wrote anything"
        );
    }

    db.drop_db().await;
}

/// Plants `settings` as the htui project's whole `settings` blob, around every writer.
async fn plant_project_settings(pool: &PgPool, settings: &serde_json::Value) {
    sqlx::query("UPDATE project SET settings = $2 WHERE id = $1")
        .bind(ids::PROJECT_HTUI.as_uuid())
        .bind(settings)
        .execute(pool)
        .await
        .expect("plant the project settings");
}

/// MOD-12 M2 R1 L2: a key cannot be merged into a `project.settings` blob that is not a JSON
/// object. `settings || jsonb_build_object(..)` would turn a scalar or an array into an array and
/// answer `Applied` with a cap nothing reads; both writers of the merge (`set_queue_setting` and
/// `set_setting`'s project rung) refuse it with `MemStore`'s sentence and write nothing, the token
/// included. A spent token is still `Stale` first. The `MemStore` halves are
/// `clear_setting_refuses_a_project_settings_that_is_not_an_object` and
/// `set_queue_setting_refuses_a_project_settings_that_is_not_an_object`.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_merge_refuses_a_non_object_settings_blob() {
    use htui_core::model::QueueSetting;
    use htui_core::store::StoreError;
    use htui_core::store::traits::{QueueTarget, QueueToken, project_settings_not_an_object};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let target = QueueTarget::Project(ids::PROJECT_HTUI);
    let cap = QueueSetting::PerTokenCapBatch;
    let rung = SettingRung::Project(ids::PROJECT_HTUI);
    let hops = SettingKey::UpstreamHops;
    for blob in [serde_json::json!([]), serde_json::json!("x")] {
        plant_project_settings(&db.pool, &blob).await;
        let read = db
            .store
            .queue_setting(target, cap)
            .await
            .expect("the read answers")
            .expect("the project exists");

        assert_eq!(
            db.store
                .set_queue_setting(target, cap, serde_json::json!(1_000), read.token)
                .await,
            Err(StoreError::Constraint(project_settings_not_an_object(
                ids::PROJECT_HTUI,
                cap
            ))),
            "{blob}: the cap write is refused"
        );
        let QueueToken::Stamp(Some(token)) = read.token else {
            panic!(
                "{blob}: a project's token is its updated_at, got {:?}",
                read.token
            );
        };
        assert_eq!(
            db.store
                .set_setting(rung, hops, serde_json::json!(1), Some(token))
                .await,
            Err(StoreError::Constraint(project_settings_not_an_object(
                ids::PROJECT_HTUI,
                hops
            ))),
            "{blob}: set_setting's project rung shares the statement and the refusal"
        );
        assert_eq!(
            db.store.queue_setting(target, cap).await.expect("read"),
            Some(read.clone()),
            "{blob}: neither refusal wrote anything, the token included"
        );
        let settings: serde_json::Value =
            sqlx::query_scalar("SELECT settings FROM project WHERE id = $1")
                .bind(ids::PROJECT_HTUI.as_uuid())
                .fetch_one(&db.pool)
                .await
                .expect("the blob reads back");
        assert_eq!(settings, blob, "{blob}: the blob is left as it was");

        let spent = QueueToken::Stamp(Some(token - TimeDelta::seconds(1)));
        assert_eq!(
            db.store
                .set_queue_setting(target, cap, serde_json::json!(1_000), spent)
                .await,
            Ok(CasOutcome::Stale(read)),
            "{blob}: a spent token is Stale before the non-object blob refuses"
        );
    }

    db.drop_db().await;
}

/// MOD-12 M2 residual: the clearing writers share the merge's guard. `clear_setting`'s project
/// rung and `clear_queue_setting` refuse a non-object `project.settings` blob with `MemStore`'s
/// sentence and write nothing, the token included; a spent token is `Stale` first.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_clear_refuses_a_non_object_settings_blob() {
    use htui_core::model::QueueSetting;
    use htui_core::store::StoreError;
    use htui_core::store::traits::{QueueTarget, QueueToken, project_settings_not_an_object};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let target = QueueTarget::Project(ids::PROJECT_HTUI);
    let cap = QueueSetting::PerTokenCapBatch;
    let rung = SettingRung::Project(ids::PROJECT_HTUI);
    let hops = SettingKey::UpstreamHops;
    for blob in [serde_json::json!([]), serde_json::json!("x")] {
        plant_project_settings(&db.pool, &blob).await;
        let read = db
            .store
            .queue_setting(target, cap)
            .await
            .expect("the read answers")
            .expect("the project exists");
        let QueueToken::Stamp(Some(token)) = read.token else {
            panic!(
                "{blob}: a project's token is its updated_at, got {:?}",
                read.token
            );
        };

        assert_eq!(
            db.store.clear_setting(rung, hops, token).await,
            Err(StoreError::Constraint(project_settings_not_an_object(
                ids::PROJECT_HTUI,
                hops
            ))),
            "{blob}: clear_setting's project rung is refused"
        );
        assert_eq!(
            db.store.clear_queue_setting(target, cap, read.token).await,
            Err(StoreError::Constraint(project_settings_not_an_object(
                ids::PROJECT_HTUI,
                cap
            ))),
            "{blob}: the cap clear is refused"
        );
        assert_eq!(
            db.store.queue_setting(target, cap).await.expect("read"),
            Some(read.clone()),
            "{blob}: neither refusal wrote anything, the token included"
        );
        let settings: serde_json::Value =
            sqlx::query_scalar("SELECT settings FROM project WHERE id = $1")
                .bind(ids::PROJECT_HTUI.as_uuid())
                .fetch_one(&db.pool)
                .await
                .expect("the blob reads back");
        assert_eq!(settings, blob, "{blob}: the blob is left as it was");

        let spent = token - TimeDelta::seconds(1);
        let stale = db.store.clear_setting(rung, hops, spent).await;
        assert!(
            matches!(stale, Ok(CasOutcome::Stale(_))),
            "{blob}: a spent token is Stale before the blob refuses, got {stale:?}"
        );
        let stale = db
            .store
            .clear_queue_setting(target, cap, QueueToken::Stamp(Some(spent)))
            .await;
        assert_eq!(
            stale,
            Ok(CasOutcome::Stale(read)),
            "{blob}: the queue clear is Stale first too"
        );
    }

    db.drop_db().await;
}
