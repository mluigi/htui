//! Box listing and editing, project settings and the queue setting.

use super::*;

/// MOD-7 D37 (blueprint; a deferred T2 finding): `boxes()` lists only this user's boxes, by
/// ascending id, each box's tools by name bytes, the order `PgStore`'s `ORDER BY id` and
/// `COLLATE "C"` give. Eight more boxes of the fixture user all sort **before** the fixture's
/// own, and `State.boxes` is a `HashMap`, so only the sort puts nine rows in id order (an
/// accidental hash order is about one in 362 880); another user's box and its tool never appear.
#[tokio::test]
async fn boxes_lists_only_this_user_s_boxes_in_id_order() {
    use crate::model::{AppUser, BoxTool};

    let mut data = crate::fixtures::demo_data();
    let template = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    let second = BoxId::from_uuid(Uuid::from_u128(1));
    let foreign = BoxId::from_uuid(Uuid::from_u128(2));
    assert!(
        second < ids::BOX && foreign < ids::BOX,
        "the planted ids sort before the fixture's"
    );
    let stranger = UserId::new();
    let now = Utc::now();
    data.users.push(AppUser {
        id: stranger,
        name: "stranger".to_owned(),
        email: None,
        created_at: now,
        updated_at: now,
    });
    let mut mine = template.clone();
    mine.id = second;
    mine.hostname = "SECOND-BOX".to_owned();
    let mut theirs = template;
    theirs.id = foreign;
    theirs.user_id = stranger;
    theirs.hostname = "ELSEWHERE".to_owned();
    data.boxes.push(mine);
    data.boxes.push(theirs);
    let extra: Vec<BoxId> = (3..=9)
        .map(|n| BoxId::from_uuid(Uuid::from_u128(n)))
        .collect();
    for (n, id) in extra.iter().enumerate() {
        let mut row = data
            .boxes
            .iter()
            .find(|row| row.id == second)
            .expect("the second box")
            .clone();
        row.id = *id;
        row.hostname = format!("EXTRA-{n}");
        data.boxes.push(row);
    }
    for (box_id, name) in [
        (second, "awk"),
        (second, "Zig"),
        (second, "_x"),
        (foreign, "leak"),
    ] {
        data.box_tools.push(BoxTool {
            box_id,
            name: name.to_owned(),
            version: "1".to_owned(),
            path: format!("/usr/bin/{name}"),
            probed_at: now,
        });
    }
    let store = MemStore::from_demo(data);
    assert_eq!(
        store.this_user(),
        Some(ids::USER),
        "the fixture user is still the oldest"
    );

    let records = store.boxes().await.expect("boxes must not fail");

    let listed: Vec<BoxId> = records.iter().map(|record| record.row.id).collect();
    let mut expected = vec![second];
    expected.extend(extra.iter().copied());
    expected.push(ids::BOX);
    assert_eq!(listed, expected, "this user's nine boxes, by ascending id");
    assert!(
        records.iter().all(|record| record.row.user_id == ids::USER),
        "no other user's box is listed: {records:?}"
    );
    let tools: Vec<&str> = records[0]
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert_eq!(tools, ["Zig", "_x", "awk"], "tools by name bytes");
    let fixture_tools: Vec<&str> = records[records.len() - 1]
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert_eq!(
        fixture_tools,
        ["cargo", "cmake", "git", "rustc"],
        "the fixture box keeps its own tools, sorted"
    );
}

/// MOD-7 milestone 2 (D41, fact-check): `edit_box` reaches only this user's boxes, as `boxes()`
/// does. Another user's box is `NotFound`, even with its right token, and writes nothing; its
/// `NotFound` also wins over a spent token and a refused tag (precedence). The Postgres half is
/// `box_identity.rs::another_users_box_is_not_found_by_edit_box`.
#[tokio::test]
async fn edit_box_refuses_another_user_s_box_as_not_found() {
    use crate::model::{AppUser, BoxEdit};

    let mut data = crate::fixtures::demo_data();
    let mut theirs = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    let foreign = BoxId::from_uuid(Uuid::from_u128(2));
    let stranger = UserId::new();
    let now = Utc::now();
    data.users.push(AppUser {
        id: stranger,
        name: "stranger".to_owned(),
        email: None,
        created_at: now,
        updated_at: now,
    });
    theirs.id = foreign;
    theirs.user_id = stranger;
    theirs.hostname = "ELSEWHERE".to_owned();
    data.boxes.push(theirs);
    let store = MemStore::from_demo(data);
    assert_ne!(
        store.this_user(),
        Some(stranger),
        "the fixture user stays this user: the stranger was created later"
    );
    let before = store.box_row(foreign).await.expect("box_row never fails");
    assert!(before.is_some(), "the stranger's box is stored");

    let tags = |tags: &[&str]| BoxEdit {
        declared_tags: Some(tags.iter().map(|tag| (*tag).to_owned()).collect()),
        quirks: None,
        executor: None,
    };
    let right_token = store.edit_box(foreign, 0, tags(&["gpu"])).await;
    assert!(
        matches!(right_token, Err(StoreError::NotFound { entity: "box", .. })),
        "another user's box is NotFound even with its right token, got {right_token:?}"
    );
    let precedence = store.edit_box(foreign, 7, tags(&["BAD"])).await;
    assert!(
        matches!(precedence, Err(StoreError::NotFound { entity: "box", .. })),
        "NotFound wins over a spent token and a refused tag, got {precedence:?}"
    );
    assert_eq!(
        store.box_row(foreign).await.expect("box_row never fails"),
        before,
        "the stranger's row is untouched"
    );
}

/// MOD-2 plan D70: `project.settings` is readable per project, because the per-run token cap
/// lives in it and a chat reads it at `ChatStart`.
///
/// A project the store does not hold answers `None` rather than an empty document: the caller
/// refuses the chat, and an invented `{}` would silently mean "this project has no cap".
#[tokio::test]
async fn project_settings_reads_the_column_or_nothing() {
    let store = MemStore::demo();
    let settings = store
        .project_settings(ids::PROJECT_HTUI)
        .await
        .expect("the read must not fail")
        .expect("the demo fixture holds this project");
    assert!(
        settings.is_object(),
        "`project.settings` is `JSONB NOT NULL`, so the value is a document: {settings}"
    );
    assert_eq!(
        store
            .project_settings(ProjectId::new())
            .await
            .expect("the read must not fail"),
        None,
        "a project this store has never seen is absent, not unconfigured"
    );
}

/// MOD-2 plan D74: `upsert_agent_box` can neither set nor clear `quota` / `quota_at`, so a
/// re-probe cannot discard a latch that landed after it read the row.
///
/// The memory half of the claim `pg_criteria.rs` makes in SQL. Both paths, because both are
/// `EXCLUDED.quota` in the statement being changed: an insert carrying a quota stores `None`,
/// and a conflict carrying one preserves the stored pair.
#[tokio::test]
async fn upsert_agent_box_cannot_write_the_quota_columns() {
    let store = MemStore::demo();
    let stamp = Utc::now();
    let probed = AgentBox {
        agent_id: ids::AGENT_CLAUDE,
        box_id: ids::BOX,
        enabled: true,
        version: Some("1.2.3".to_owned()),
        path: Some("claude".to_owned()),
        probed_at: Some(stamp),
        quota: Some(json!({ "invented": "by the probe" })),
        quota_at: Some(stamp),
        updated_at: stamp,
        probe: Some(json!({ "status": "ready", "source": "probe" })),
    };
    store
        .upsert_agent_box(&probed)
        .await
        .expect("the insert lands");
    let fresh = store
        .read(|state| {
            state
                .agent_boxes
                .get(&(ids::AGENT_CLAUDE, ids::BOX))
                .cloned()
        })
        .expect("the row is stored");
    assert_eq!(
        (fresh.quota.as_ref(), fresh.quota_at),
        (None, None),
        "the two columns are not in the INSERT list: a probe has no business seeding an \
             allowance it never observed"
    );
    assert_eq!(
        fresh.probe.as_ref(),
        probed.probe.as_ref(),
        "every other column the upsert does write is written"
    );

    let latched = json!({ "source": "acp_meta_rate_limit", "spend": { "session_micros": 351 } });
    let quota_at = Utc::now();
    store
        .set_agent_box_quota(ids::AGENT_CLAUDE, ids::BOX, latched.clone(), quota_at)
        .await
        .expect("the only writer of the two columns writes them");

    // The conflict path: the re-probe hands back the row it read *before* the latch.
    store
        .upsert_agent_box(&AgentBox {
            version: Some("1.3.0".to_owned()),
            quota: Some(json!({ "stale": "read before the latch" })),
            quota_at: None,
            ..probed.clone()
        })
        .await
        .expect("the update lands");
    let after = store
        .read(|state| {
            state
                .agent_boxes
                .get(&(ids::AGENT_CLAUDE, ids::BOX))
                .cloned()
        })
        .expect("the row is stored");
    assert_eq!(
        after.quota.as_ref(),
        Some(&latched),
        "the stored document is still the latch's; the upsert's is discarded, not the other \
             way round (D74)"
    );
    assert_eq!(after.quota_at, Some(quota_at), "and its timestamp with it");
    assert_eq!(
        after.version.as_deref(),
        Some("1.3.0"),
        "the columns the upsert *does* own still take the new row's values"
    );

    // Nor does a `None` clear them, the way a `None` probe clears its own column — and nothing
    // else does either (review L-6).
    store
        .upsert_agent_box(&AgentBox {
            quota: None,
            quota_at: None,
            ..probed
        })
        .await
        .expect("the second update lands");
    let cleared = store
        .read(|state| {
            state
                .agent_boxes
                .get(&(ids::AGENT_CLAUDE, ids::BOX))
                .cloned()
        })
        .expect("the row is stored");
    assert_eq!(
        cleared.quota.as_ref(),
        Some(&latched),
        "`upsert_agent_box` has no way to clear a latch either — and today **nothing** does: \
             `set_agent_box_quota` takes a `Value` and a `DateTime`, so the single writer can \
             replace the pair and not blank it (the gap is documented on the trait method, and \
             MOD-7's unregistration is the caller that turns both into `Option`s)"
    );
    assert_eq!(cleared.quota_at, Some(quota_at));
}

/// PRD's "`project.settings` loses nothing", asserted on the bytes rather than on `Value`
/// equality, which is what `MemStore` can promise and JSONB cannot: Postgres normalises key
/// order and number text, so `settings_project_rung_merges_keys` asserts per-key `Value`
/// equality on both stores and this one asserts the stronger thing on the one store that can.
///
/// The seeded blob carries keys MOD-4 and MOD-12 own and this writer has never heard of. A
/// typed `ProjectSettings` round-trip — the shape D7 exists to refuse — would drop every one
/// of them, and `1.5` is there because it would also be the first to come back as `1.5000001`.
#[tokio::test]
async fn set_setting_project_rung_leaves_unknown_keys_byte_identical() {
    let store = MemStore::demo();
    let seeded = json!({
        "token_budget": 90_000,
        "retention_days": 30,
        "keep_raw_events": true,
        "orchestration": { "max_parallel_steps": 3, "window": ["22:00", "06:00"] },
        "per_token_cap_run": 1.5,
    });
    let token = store.write(|state| {
        let project = state
            .projects
            .get_mut(&ids::PROJECT_HTUI)
            .expect("the fixture project");
        project.settings = seeded.clone();
        project.updated_at
    });
    let before = seeded.to_string();

    let written = store
        .set_setting(
            SettingRung::Project(ids::PROJECT_HTUI),
            SettingKey::UpstreamHops,
            json!(1),
            Some(token),
        )
        .await
        .expect("the merge lands");
    let CasOutcome::Applied(written) = written else {
        panic!("the token was read a statement ago: {written:?}");
    };

    /// `project.settings` as stored, read back through the trait rather than out of `State`:
    /// the merge has to be visible where the resolvers look.
    async fn settings(store: &MemStore, label: &str) -> Value {
        store
            .project(ids::PROJECT_HTUI)
            .await
            .unwrap_or_else(|error| panic!("{label}: the read must not fail: {error}"))
            .unwrap_or_else(|| panic!("{label}: the project survives its settings write"))
            .settings
    }

    let merged = settings(&store, "after the merge").await;
    for (key, value) in seeded.as_object().expect("a JSON object") {
        assert_eq!(
            merged.get(key).map(ToString::to_string),
            Some(value.to_string()),
            "`{key}` is byte-identical to what was there before the merge"
        );
    }
    let mut expected = seeded.clone();
    expected
        .as_object_mut()
        .expect("a JSON object")
        .insert("upstream_hops".to_owned(), json!(1));
    assert_eq!(
        merged.to_string(),
        expected.to_string(),
        "the document is the one that was there plus exactly one key"
    );

    store
        .clear_setting(
            SettingRung::Project(ids::PROJECT_HTUI),
            SettingKey::UpstreamHops,
            written.updated_at,
        )
        .await
        .expect("the clear lands");
    assert_eq!(
        settings(&store, "after the clear").await.to_string(),
        before,
        "the clear leaves the document exactly as the merge found it"
    );
}

/// Review L4: the two writers of `project.settings` agree about a blob that is not an object.
///
/// `set_setting` refuses it - a key cannot be merged into a scalar - while `clear_setting` used
/// to reach for `as_object_mut`, find `None`, drop the `remove` on the floor and answer
/// `Applied` with a freshly advanced token. "The key is gone" and "the key was never reachable"
/// are different facts and only one of them was true.
///
/// Nothing in the tree writes a non-object today - `project.settings` is `JSONB NOT NULL
/// DEFAULT '{}'` on Postgres and `create_project` seeds `{}` here - which is exactly why it is
/// worth pinning: the refusal is the only thing standing between a hand-edited row and a clear
/// that reports success.
#[tokio::test]
async fn clear_setting_refuses_a_project_settings_that_is_not_an_object() {
    let store = MemStore::demo();
    let rung = SettingRung::Project(ids::PROJECT_HTUI);
    let token = store.write(|state| {
        let project = state
            .projects
            .get_mut(&ids::PROJECT_HTUI)
            .expect("the fixture project");
        project.settings = json!("a hand-edited scalar");
        project.updated_at
    });

    let merged = store
        .set_setting(rung, SettingKey::UpstreamHops, json!(1), Some(token))
        .await;
    let cleared = store
        .clear_setting(rung, SettingKey::UpstreamHops, token)
        .await;
    match (merged, cleared) {
        (Err(StoreError::Constraint(on_set)), Err(StoreError::Constraint(on_clear))) => {
            assert_eq!(
                on_clear, on_set,
                "one blob, one sentence: the two writers say the same thing about it"
            );
            assert!(
                on_clear.contains("is not a JSON object"),
                "and it names what is wrong with the blob, got `{on_clear}`"
            );
        }
        other => panic!("both writers refuse a non-object, got {other:?}"),
    }

    let (settings, after) = store.read(|state| {
        let project = state
            .projects
            .get(&ids::PROJECT_HTUI)
            .expect("the fixture project");
        (project.settings.clone(), project.updated_at)
    });
    assert_eq!(
        settings,
        json!("a hand-edited scalar"),
        "a refused clear removed nothing"
    );
    assert_eq!(after, token, "and did not advance the token either");
}

/// MOD-12 M2 review R1 L2: a queue cap cannot be merged into a `project.settings` blob that is
/// not a JSON object either; the refusal is `set_setting`'s sentence and writes nothing, the
/// token included. The Postgres half is
/// `pg_criteria.rs::a_project_merge_refuses_a_non_object_settings_blob`.
#[tokio::test]
async fn set_queue_setting_refuses_a_project_settings_that_is_not_an_object() {
    use crate::model::QueueSetting;
    use crate::store::traits::{QueueTarget, project_settings_not_an_object};

    let target = QueueTarget::Project(ids::PROJECT_HTUI);
    let cap = QueueSetting::PerTokenCapBatch;
    for blob in [json!([]), json!("x")] {
        let store = MemStore::demo();
        store.set_project_settings(ids::PROJECT_HTUI, blob.clone());
        let read = store
            .queue_setting(target, cap)
            .await
            .expect("the read answers")
            .expect("the project exists");
        assert_eq!(
            store
                .set_queue_setting(target, cap, json!(1_000), read.token)
                .await,
            Err(StoreError::Constraint(project_settings_not_an_object(
                ids::PROJECT_HTUI,
                cap
            ))),
            "{blob}"
        );
        assert_eq!(
            store.queue_setting(target, cap).await.expect("read"),
            Some(read),
            "{blob}: the refusal wrote nothing, the token included"
        );
        assert_eq!(
            store
                .project_settings(ids::PROJECT_HTUI)
                .await
                .expect("read"),
            Some(blob.clone()),
            "{blob}: the blob is left as it was"
        );
    }
}
