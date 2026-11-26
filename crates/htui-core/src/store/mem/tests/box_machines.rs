//! Second machines and box settings in memory: choices, worker logs and `edit_box`.

use super::*;

/// The fixture plus a stranger (created after the fixture user, so not this user) owning a
/// copy of the fixture box, and a second box of this user's named `SECOND`. Returns the
/// store, the stranger, the stranger's box and the second box.
fn demo_with_foreign_and_second_box() -> (MemStore, UserId, BoxId, BoxId) {
    use crate::model::AppUser;

    let mut data = crate::fixtures::demo_data();
    let fixture_box = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    let stranger = UserId::new();
    let now = Utc::now();
    data.users.push(AppUser {
        id: stranger,
        name: "stranger".to_owned(),
        email: None,
        created_at: now,
        updated_at: now,
    });
    let foreign = BoxId::from_uuid(Uuid::from_u128(2));
    let mut theirs = fixture_box.clone();
    theirs.id = foreign;
    theirs.user_id = stranger;
    theirs.hostname = "ELSEWHERE".to_owned();
    data.boxes.push(theirs);
    let second = BoxId::from_uuid(Uuid::from_u128(3));
    let mut mine = fixture_box;
    mine.id = second;
    mine.hostname = "SECOND".to_owned();
    data.boxes.push(mine);
    let store = MemStore::from_demo(data);
    assert_ne!(
        store.this_user(),
        Some(stranger),
        "the fixture user stays this user"
    );
    (store, stranger, foreign, second)
}

/// MOD-43 M1 (P2, P4): a second machine of this user gets its own `local` row, under its
/// hostname suffixed with its id when a target already holds the hostname, and the same row
/// on a later ask; another user's box is `NotFound` for `box_target` and missing from
/// `box_choices`, which lists both machines of this user by hostname bytes. The Postgres half
/// is `pg_criteria.rs::box_target_and_box_choices_see_another_machine`.
#[tokio::test]
async fn box_target_and_box_choices_see_a_second_machine_in_memory() {
    use crate::model::{NewTarget, TargetId, TargetKind};

    let (store, _, foreign, second) = demo_with_foreign_and_second_box();
    store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "SECOND".to_owned(),
            kind: TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("a docker target named like the second box");

    let bound = store
        .box_target(second)
        .await
        .expect("the second box's row");
    assert_eq!(
        (bound.kind, bound.box_id, bound.name.as_str()),
        (TargetKind::Local, Some(second), "SECOND (00000000)"),
        "the hostname is taken, so the row carries the box id's first 8 hex"
    );
    assert_eq!(
        store.box_target(second).await.expect("a second ask"),
        bound,
        "the same row on a later ask"
    );
    let here = store.box_target(ids::BOX).await.expect("this box's row");
    assert_ne!(here.id, bound.id, "one row per machine");
    assert!(
        matches!(
            store.box_target(foreign).await,
            Err(StoreError::NotFound { entity: "box", .. })
        ),
        "another user's box is NotFound"
    );

    let choices = store
        .box_choices(ids::HTUI_ANA_2)
        .await
        .expect("the box choices");
    let listed: Vec<BoxId> = choices.boxes.iter().map(|choice| choice.box_id).collect();
    let fixture = store
        .boxes()
        .await
        .expect("boxes")
        .into_iter()
        .find(|record| record.row.id == ids::BOX)
        .expect("the fixture box")
        .row
        .hostname;
    let mut expected = vec![(fixture, ids::BOX), ("SECOND".to_owned(), second)];
    expected.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
    assert_eq!(
        listed,
        expected.into_iter().map(|(_, id)| id).collect::<Vec<_>>(),
        "both machines of this user, by hostname bytes; not the stranger's"
    );
    assert!(
        choices
            .boxes
            .iter()
            .all(|choice| choice.no_checkout.is_empty()),
        "a project with no repo needs no checkout"
    );

    // MOD-43 M1 (P7): the item's primary repo, checked out nowhere. The second machine names
    // it; this box never does, its isolator answers a local run.
    let project = store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("the item")
        .expect("the item exists")
        .project_id;
    let core = store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: project,
            name: "m43-core".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: Vcs::Git,
        })
        .await
        .expect("a primary repo");
    let no_checkout = async || -> Vec<(BoxId, Vec<String>)> {
        store
            .box_choices(ids::HTUI_ANA_2)
            .await
            .expect("the box choices")
            .boxes
            .into_iter()
            .map(|choice| (choice.box_id, choice.no_checkout))
            .collect()
    };
    let found = no_checkout().await;
    assert!(
        found.contains(&(second, vec!["m43-core".to_owned()]))
            && found.contains(&(ids::BOX, Vec::new())),
        "the second machine has no checkout of the primary; this box is not asked: {found:?}"
    );
    store
        .upsert_repo_box_path(&crate::model::RepoBoxPath {
            repo_id: core.id,
            box_id: second,
            local_path: "/src/m43-core".to_owned(),
            updated_at: Utc::now(),
        })
        .await
        .expect("a checkout on the second machine");
    assert!(
        no_checkout()
            .await
            .iter()
            .all(|(_, repos)| repos.is_empty()),
        "a checkout empties the list"
    );
}

fn worker_line(text: &str) -> crate::model::NewWorkerLog {
    crate::model::NewWorkerLog {
        logged_at: Utc::now(),
        level: crate::model::WorkerLogLevel::Info,
        target: "htui::worker".to_owned(),
        text: text.to_owned(),
    }
}

/// MOD-122 M2 plan D1 (blueprint F2): another user's box is `NotFound` on append and `false`
/// on the level, its blob untouched; a read returns only this user's rows. The Postgres half
/// is `worker_log_pg.rs::another_users_box_is_refused_and_unread`.
#[tokio::test]
async fn worker_log_another_user_s_box_is_refused_and_unread_in_memory() {
    use crate::model::LogShipLevel;
    use crate::store::WorkerLogStore as _;

    let (store, stranger, foreign, _) = demo_with_foreign_and_second_box();
    let answer = store
        .append_worker_logs(foreign, &[worker_line("theirs")])
        .await;
    assert!(
        matches!(answer, Err(StoreError::NotFound { entity: "box", .. })),
        "another user's box is NotFound, got {answer:?}"
    );
    let before = store.box_row(foreign).await.expect("box_row never fails");
    assert!(
        !store
            .set_box_log_level(foreign, Some(LogShipLevel::Debug))
            .await
            .expect("the level is answered"),
        "another user's box is `false`"
    );
    assert_eq!(
        store.box_row(foreign).await.expect("box_row never fails"),
        before,
        "their blob is untouched"
    );

    // No trait path writes a stranger's row, so it is planted, as Postgres would hold it.
    store.write(|state| {
        state.worker_log_last_id += 1;
        state.worker_logs.push(super::super::WorkerLogRow {
            user_id: stranger,
            line: crate::model::WorkerLogLine {
                id: state.worker_log_last_id,
                box_id: Some(foreign),
                box_name: "ELSEWHERE".to_owned(),
                logged_at: Utc::now(),
                received_at: Utc::now(),
                level: crate::model::WorkerLogLevel::Error,
                target: "htui::worker".to_owned(),
                text: "theirs".to_owned(),
            },
        });
    });
    store
        .append_worker_logs(ids::BOX, &[worker_line("mine")])
        .await
        .expect("this user's box takes the line");
    for after in [None, Some(0)] {
        let read = store.worker_logs(after, 100).await.expect("a read");
        let texts: Vec<&str> = read.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, ["mine"], "only this user's rows ({after:?})");
    }
}

/// MOD-122 M2 plan D4 (blueprint F2): the cap is per box, so one box over it leaves another
/// box's rows alone, and a row is stamped with its own box's hostname. The Postgres half is
/// `worker_log_pg.rs::the_cap_leaves_another_box_alone`.
#[tokio::test]
async fn worker_log_cap_leaves_another_box_alone_in_memory() {
    use crate::store::WorkerLogStore as _;

    let (store, _, _, second) = demo_with_foreign_and_second_box();
    let four: Vec<_> = (1..=4).map(|n| worker_line(&format!("a-{n}"))).collect();
    store
        .append_worker_logs(ids::BOX, &four)
        .await
        .expect("the fixture box takes four");
    store
        .append_worker_logs(second, &[worker_line("b-1"), worker_line("b-2")])
        .await
        .expect("the second box takes two");
    let far_past = Utc::now() - TimeDelta::days(3650);
    assert_eq!(
        store.prune_worker_logs(far_past, 3).await.expect("a sweep"),
        1,
        "only the fixture box is over the cap"
    );
    let read = store.worker_logs(None, 100).await.expect("a read");
    let rows: Vec<(&str, &str)> = read
        .iter()
        .map(|line| (line.box_name.as_str(), line.text.as_str()))
        .collect();
    assert_eq!(
        rows,
        [
            ("DESKTOP-HTUI", "a-2"),
            ("DESKTOP-HTUI", "a-3"),
            ("DESKTOP-HTUI", "a-4"),
            ("SECOND", "b-1"),
            ("SECOND", "b-2"),
        ]
    );
}

/// MOD-122 M2 plan D7: a `box.settings` blob that is not an object takes no level, set or
/// cleared: `Constraint(BOX_SETTINGS_NOT_AN_OBJECT)`, and the row is untouched. The Postgres
/// half is `worker_log_pg.rs::a_non_object_blob_takes_no_level`.
#[tokio::test]
async fn worker_log_level_refuses_a_non_object_blob_in_memory() {
    use crate::model::LogShipLevel;
    use crate::store::WorkerLogStore as _;
    use crate::store::traits::BOX_SETTINGS_NOT_AN_OBJECT;

    for blob in [json!([]), json!("x"), Value::Null] {
        let store = demo_with_box_settings(blob.clone());
        let before = store.box_row(ids::BOX).await.expect("box_row never fails");
        for level in [Some(LogShipLevel::Debug), None] {
            match store.set_box_log_level(ids::BOX, level).await {
                Err(StoreError::Constraint(said)) => {
                    assert_eq!(said, BOX_SETTINGS_NOT_AN_OBJECT, "{blob}");
                }
                other => panic!("{blob}: a non-object blob is a Constraint, got {other:?}"),
            }
        }
        assert_eq!(
            store.box_row(ids::BOX).await.expect("box_row never fails"),
            before,
            "{blob}: the refusal wrote nothing"
        );
    }
}

/// MOD-122 M2 (blueprint F13): an empty store has no user, so an append is `NotFound` and a
/// read is empty; setting a level stamps `updated_at` and leaves `edit_version` alone.
#[tokio::test]
async fn worker_log_needs_a_user_and_a_level_stamps_updated_at_in_memory() {
    use crate::model::LogShipLevel;
    use crate::store::WorkerLogStore as _;

    let empty = MemStore::new();
    assert!(matches!(
        empty
            .append_worker_logs(ids::BOX, &[worker_line("x")])
            .await,
        Err(StoreError::NotFound { entity: "box", .. })
    ));
    assert_eq!(
        empty.worker_logs(None, 10).await.expect("a read"),
        Vec::new()
    );

    let store = demo_with_box_settings(json!({}));
    let before = store
        .box_row(ids::BOX)
        .await
        .expect("box_row never fails")
        .expect("the fixture box");
    assert!(
        store
            .set_box_log_level(ids::BOX, Some(LogShipLevel::Info))
            .await
            .expect("the level is set")
    );
    let after = store
        .box_row(ids::BOX)
        .await
        .expect("box_row never fails")
        .expect("the fixture box");
    assert!(
        after.updated_at > before.updated_at,
        "updated_at is stamped"
    );
    assert_eq!(after.edit_version, before.edit_version);
}

/// The demo store with the fixture box's `box.settings` replaced by `settings`.
fn demo_with_box_settings(settings: Value) -> MemStore {
    let mut data = crate::fixtures::demo_data();
    data.boxes
        .iter_mut()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .settings = settings;
    MemStore::from_demo(data)
}

/// MOD-41 plan D10: an executor edit writes that key alone; every other key of the blob,
/// known or not, survives. The Postgres half is
/// `pg_criteria.rs::edit_box_keeps_every_other_settings_key`.
#[tokio::test]
async fn edit_box_keeps_every_other_settings_key_in_memory() {
    use crate::model::{BoxEdit, Executor};

    let store = demo_with_box_settings(json!({
        "max_concurrent_items": 1,
        "command_limits": {"verify": 2},
        "x": true,
    }));
    let token = store
        .box_row(ids::BOX)
        .await
        .expect("box_row never fails")
        .expect("the fixture box")
        .edit_version;
    let written = store
        .edit_box(
            ids::BOX,
            token,
            BoxEdit {
                executor: Some(Executor::Worker),
                ..BoxEdit::default()
            },
        )
        .await
        .expect("the edit is answered");
    let CasOutcome::Applied(row) = written else {
        panic!("an executor edit on the current token applies, got {written:?}");
    };
    assert_eq!(
        row.settings,
        json!({
            "max_concurrent_items": 1,
            "command_limits": {"verify": 2},
            "x": true,
            "executor": "worker",
        }),
        "all four keys are present"
    );
    assert_eq!(row.edit_version, token + 1, "the edit moves the token");
}

/// MOD-41 plan D10: a `box.settings` blob that is not a JSON object cannot take the executor
/// key. The edit is `Constraint(BOX_SETTINGS_NOT_AN_OBJECT)` and writes nothing, the token
/// included; an edit that does not name the executor still applies to the same row. The
/// Postgres half is `pg_criteria.rs::edit_box_refuses_a_non_object_settings_blob`.
#[tokio::test]
async fn edit_box_refuses_a_non_object_settings_blob_in_memory() {
    use crate::model::{BoxEdit, Executor};
    use crate::store::traits::BOX_SETTINGS_NOT_AN_OBJECT;

    for blob in [json!([]), json!("x")] {
        let store = demo_with_box_settings(blob.clone());
        let before = store
            .box_row(ids::BOX)
            .await
            .expect("box_row never fails")
            .expect("the fixture box");
        let refused = store
            .edit_box(
                ids::BOX,
                before.edit_version,
                BoxEdit {
                    executor: Some(Executor::Tui),
                    ..BoxEdit::default()
                },
            )
            .await;
        match refused {
            Err(StoreError::Constraint(said)) => {
                assert_eq!(said, BOX_SETTINGS_NOT_AN_OBJECT, "{blob}");
            }
            other => panic!("{blob}: a non-object blob is a Constraint, got {other:?}"),
        }
        assert_eq!(
            store.box_row(ids::BOX).await.expect("box_row never fails"),
            Some(before.clone()),
            "{blob}: the refused edit wrote nothing, the token included"
        );

        let quirks = store
            .edit_box(
                ids::BOX,
                before.edit_version,
                BoxEdit {
                    quirks: Some("no executor named".to_owned()),
                    ..BoxEdit::default()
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
        let tui = || BoxEdit {
            executor: Some(Executor::Tui),
            ..BoxEdit::default()
        };
        assert_eq!(
            store.edit_box(ids::BOX, before.edit_version, tui()).await,
            Ok(CasOutcome::Stale(row.clone())),
            "{blob}: a spent token is Stale before the non-object blob refuses"
        );
        let unknown = BoxId::new();
        match store.edit_box(unknown, row.edit_version, tui()).await {
            Err(StoreError::NotFound { entity: "box", id }) => {
                assert_eq!(id, unknown.to_string(), "{blob}");
            }
            other => panic!("{blob}: an unknown box is NotFound, got {other:?}"),
        }
        assert_eq!(
            store.box_row(ids::BOX).await.expect("box_row never fails"),
            Some(row),
            "{blob}: neither refusal wrote anything"
        );
    }
}
