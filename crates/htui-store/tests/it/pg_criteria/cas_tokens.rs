//! The `cas_tokens` topic of `pg_criteria`.

use super::*;

/// MOD-2 milestone 9's five inherent prompt reads (blueprint B.13), against the fixture.
///
/// `prompt_template`, `skill`, `skill_version`, `skill_binding` and `box_tool` are the prompt
/// inputs `docs/ANA-9.md` §4.4 does **not** mirror, so these five never became `ReadStore`
/// methods and `Backend`'s offline arm refuses them (plan D109). What they cannot get from the
/// conformance suite they get here: the fixture's own rows, read through Postgres, compared
/// against the `MemStore` that the suite pins — which is only possible because `load_demo` now
/// inserts those four tables too (blueprint E-7).
#[tokio::test(flavor = "multi_thread")]
async fn inherent_prompt_reads_answer_the_fixture() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let mem = htui_core::store::MemStore::demo();

    // Ten names, one version each, ordered by `(name, version)` in byte order (ANA-5 §4.6).
    let templates = db
        .store
        .prompt_templates(ids::PROJECT_HTUI)
        .await
        .expect("prompt_templates must not fail");
    assert_eq!(
        templates.len(),
        10,
        "the fixture seeds one version of each of the ten default templates per project"
    );
    assert_eq!(
        templates,
        mem.prompt_templates(ids::PROJECT_HTUI)
            .await
            .expect("MemStore::prompt_templates"),
        "Postgres and the reference store answer the same rows in the same order"
    );
    assert!(
        templates
            .iter()
            .all(|row| row.project_id == ids::PROJECT_HTUI),
        "a project's templates and no other project's"
    );

    // `R-SKL-2`: the phase binding overrides the project binding of the same skill, **once**, at
    // the phase binding's pinned version and position.
    let project_level = db
        .store
        .bound_skills(ResolveScope::project(ids::PROJECT_HTUI, None))
        .await
        .expect("bound_skills must not fail");
    assert_eq!(
        project_level
            .iter()
            .map(|skill| (skill.name.as_str(), skill.version, skill.position))
            .collect::<Vec<_>>(),
        vec![("tests", Some(1), 0), ("rust-style", Some(2), 1)],
        "with no phase the project bindings stand, ordered by (position, name bytes), and an \
         unpinned binding follows the latest version"
    );

    let phase_level = db
        .store
        .bound_skills(ResolveScope::project(
            ids::PROJECT_HTUI,
            Some(ids::PHASE_HTUI_IMPLEMENT),
        ))
        .await
        .expect("bound_skills must not fail");
    assert_eq!(
        phase_level
            .iter()
            .map(|skill| (skill.name.as_str(), skill.version, skill.position))
            .collect::<Vec<_>>(),
        vec![("tests", Some(1), 0), ("rust-style", Some(1), 2)],
        "the `implement` phase pins rust-style at v1 and the collapse renders it once, at the \
         phase binding's position"
    );
    assert_eq!(
        phase_level
            .iter()
            .filter(|skill| skill.name == "rust-style")
            .count(),
        1,
        "a skill bound at both levels is rendered exactly once (R-SKL-2)"
    );
    assert_eq!(
        phase_level,
        mem.bound_skills(ResolveScope::project(
            ids::PROJECT_HTUI,
            Some(ids::PHASE_HTUI_IMPLEMENT)
        ))
        .await
        .expect("MemStore::bound_skills"),
        "the collapse is `BoundSkill::collapse` on both backends, bodies included"
    );

    // The box section: the probe's tools in name byte order, versions kept, `path` dropped.
    let profile = db
        .store
        .box_profile(db.store.this_box())
        .await
        .expect("box_profile must not fail")
        .expect("the fixture registers this box");
    assert_eq!(
        profile.tools,
        vec![
            ("cargo".to_owned(), "1.98.0".to_owned()),
            ("cmake".to_owned(), String::new()),
            ("git".to_owned(), "2.51.0".to_owned()),
            ("rustc".to_owned(), "1.98.0".to_owned()),
        ],
        "the fixture's four `box_tool` rows, name-byte-sorted, the version-less one kept"
    );
    assert_eq!(
        profile.more_tools, 0,
        "four tools is under the cap, so nothing is reported as dropped"
    );
    assert_eq!(
        profile,
        mem.box_profile(db.store.this_box())
            .await
            .expect("MemStore::box_profile")
            .expect("the fixture registers this box"),
        "the projection is `BoxProfile::project` on both backends"
    );
    assert!(
        db.store
            .box_profile(BoxId::new())
            .await
            .expect("an unknown box is not an error")
            .is_none(),
        "an id nothing has is None, not a default profile"
    );

    // ANA-5 §9's ten `app_setting` defaults, as migration `0002` seeded them.
    let settings = db
        .store
        .app_settings()
        .await
        .expect("app_settings must not fail");
    for (key, expected) in [
        ("token_budget", 120_000_i64),
        ("prompt_upstream_hops", 2),
        ("max_skill_tokens", 20_000),
        ("excerpt_max_files", 12),
        ("excerpt_file_line_cap", 400),
        ("excerpt_head_lines", 200),
        ("excerpt_max_file_bytes", 524_288),
        ("excerpt_max_scan_files", 20_000),
        ("excerpt_provider_deadline_ms", 1_500),
    ] {
        assert_eq!(
            settings.get(key).and_then(serde_json::Value::as_i64),
            Some(expected),
            "app_setting.{key} is the ANA-5 §9 default the migration seeded"
        );
    }
    assert_eq!(
        settings
            .get("prompt_reserve_fraction")
            .and_then(serde_json::Value::as_f64),
        Some(0.10),
        "the tenth key is the one fractional default"
    );

    // `item_kind`, the read `{{item_kind}}` needs and §6.1 returns nowhere (blueprint E-6).
    let item = db
        .store
        .item(ids::HTUI_FEAT_1)
        .await
        .expect("item must not fail")
        .expect("the fixture holds FEAT-1");
    let kind = db
        .store
        .item_kind(item.kind_id)
        .await
        .expect("item_kind must not fail")
        .expect("every item's kind_id references a row");
    assert_eq!(
        (kind.prefix.as_str(), kind.name.as_str()),
        ("FEAT", "feature"),
        "the kind behind FEAT-1 is the one the key prefix names"
    );
    assert_eq!(
        Some(kind),
        mem.item_kind(item.kind_id)
            .await
            .expect("MemStore::item_kind"),
        "the two backends answer the same row"
    );

    db.drop_db().await;
}

/// D3's token is the migration's `BEFORE UPDATE` trigger's, and nothing a caller sends can become
/// one.
///
/// `store::conformance`'s `workspace_round_trip_and_cas` can say the token *advanced*; only SQL can
/// say **who advanced it**. Three claims Postgres alone can carry: the stamp a write leaves lies
/// strictly between two server-side `clock_timestamp()` readings taken around it, so it is the
/// server's clock rather than the client's; two writes in a row leave two distinct, strictly
/// increasing stamps; and an `updated_at` the caller puts in the row it hands to
/// `upsert_workspace_box_path` is discarded rather than stored - which is what "no write path may
/// set `updated_at` by hand" (`0001_init.sql:567`) means from the outside.
///
/// The App settings rung is included because its `UPDATE app_setting SET value = $2` names one
/// column and still moves the token: `app_setting` is in the trigger loop (`0001_init.sql:577`).
#[tokio::test(flavor = "multi_thread")]
async fn cas_tokens_advance_by_the_trigger_alone() {
    let Some(db) = common::demo_db().await else {
        return;
    };

    /// The server's wall clock, read on a pooled connection of its own.
    async fn server_now(pool: &PgPool) -> DateTime<Utc> {
        sqlx::query_scalar::<_, DateTime<Utc>>("SELECT clock_timestamp()")
            .fetch_one(pool)
            .await
            .expect("the server answers its own clock")
    }

    /// `CasOutcome::Applied`'s row, or a panic naming what came back instead.
    fn applied<T: std::fmt::Debug>(outcome: CasOutcome<T>) -> T {
        match outcome {
            CasOutcome::Applied(row) => row,
            CasOutcome::Stale(row) => panic!("expected Applied, got Stale({row:?})"),
        }
    }

    let created = db
        .store
        .create_workspace(NewWorkspace {
            id: WorkspaceId::new(),
            slug: "trigger".to_owned(),
            name: "Trigger".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the create lands");

    let rename = |name: &str| WorkspacePatch {
        name: Some(name.to_owned()),
        ..WorkspacePatch::default()
    };

    let opened = server_now(&db.pool).await;
    let first = applied(
        db.store
            .update_workspace(created.id, created.updated_at, rename("First"))
            .await
            .expect("the first edit lands"),
    );
    let closed = server_now(&db.pool).await;

    assert!(
        first.updated_at > opened && first.updated_at < closed,
        "the token is the server's clock_timestamp(), taken while the statement ran: \
         {opened} < {} < {closed}",
        first.updated_at
    );
    assert_ne!(
        first.updated_at, created.updated_at,
        "the token the caller edited from is not the token it edits into"
    );

    let second = applied(
        db.store
            .update_workspace(first.id, first.updated_at, rename("Second"))
            .await
            .expect("the second edit lands"),
    );
    assert!(
        second.updated_at > first.updated_at,
        "two writes in a row leave two distinct tokens, so neither can be replayed"
    );

    // A caller that fills `updated_at` in the row it hands over is writing into a column the
    // trigger and the column default own; the year 2000 is there to be conspicuous if it landed.
    let caller_stamp =
        DateTime::<Utc>::from_timestamp(946_684_800, 0).expect("2000-01-01 is a date");
    let before_path = server_now(&db.pool).await;
    db.store
        .upsert_workspace_box_path(&WorkspaceBoxPath {
            workspace_id: second.id,
            box_id: ids::BOX,
            folder_path: "/srv/trigger".to_owned(),
            updated_at: caller_stamp,
        })
        .await
        .expect("the path insert lands");
    let stored = db
        .store
        .workspace_box_paths(second.id)
        .await
        .expect("the read-back")
        .pop()
        .expect("the row that was just written");
    assert!(
        stored.updated_at > before_path,
        "the caller's {caller_stamp} was discarded for the server's own stamp, got {}",
        stored.updated_at
    );

    let token = db
        .store
        .setting(SettingRung::App, SettingKey::TokenBudget)
        .await
        .expect("the App rung read")
        .expect("migration 0002 seeds token_budget");
    let opened = server_now(&db.pool).await;
    let written = applied(
        db.store
            .set_setting(
                SettingRung::App,
                SettingKey::TokenBudget,
                serde_json::json!(90_000),
                Some(token.updated_at),
            )
            .await
            .expect("the App rung write lands"),
    );
    let closed = server_now(&db.pool).await;
    assert!(
        written.updated_at > opened && written.updated_at < closed,
        "`UPDATE app_setting SET value = $2` names one column and the trigger still moves the \
         token: {opened} < {} < {closed}",
        written.updated_at
    );

    db.drop_db().await;
}

/// The `Project` rung merges **one key** and touches **one other column**: the whole `project` row
/// is diffed as `jsonb` before and after, and only `settings` and `updated_at` may differ (D7, D8).
///
/// `store::conformance`'s `settings_project_rung_merges_keys` asserts per-key equality of the
/// settings document, because JSONB's own normalisation makes byte identity unassertable across
/// `MemStore` and `PgStore`; `store::mem`'s
/// `set_setting_project_rung_leaves_unknown_keys_byte_identical` is the memory half. This is the
/// Postgres half, and it can say two things neither of those can: that no **other column** of
/// `project` moved - `slug`, `name`, `secret_provider`, `created_by` and the rest - and that a
/// clear puts the document back to the same JSONB it found, which is byte identity on this side of
/// the seam.
///
/// The whole row rather than a chosen column list, for the reason
/// `set_step_prompt_writes_only_the_digest_and_the_record` gives: a column a later migration adds
/// is covered without anyone remembering to extend this.
#[tokio::test(flavor = "multi_thread")]
async fn set_setting_project_rung_changes_only_settings_and_updated_at() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let id = ids::PROJECT_HTUI;
    let rung = SettingRung::Project(id);

    /// The `project` row as a JSON object, so two of them can be diffed key by key.
    async fn row(pool: &PgPool, id: ProjectId) -> serde_json::Map<String, serde_json::Value> {
        let row = sqlx::query("SELECT to_jsonb(p) AS row FROM project p WHERE p.id = $1")
            .bind(id.as_uuid())
            .fetch_one(pool)
            .await
            .expect("the fixture project is there");
        match row.get::<serde_json::Value, _>("row") {
            serde_json::Value::Object(map) => map,
            other => panic!("to_jsonb of a row is an object, got {other}"),
        }
    }

    /// The `settings` column of such a row, which every fixture project seeds as an object.
    fn settings(row: &serde_json::Map<String, serde_json::Value>) -> &serde_json::Value {
        row.get("settings").expect("project.settings is a column")
    }

    let project = db
        .store
        .project(id)
        .await
        .expect("the project read")
        .expect("the fixture project");
    let before = row(&db.pool, id).await;
    assert!(
        settings(&before)
            .as_object()
            .is_some_and(|map| !map.is_empty()),
        "the fixture seeds keys this write must not disturb"
    );

    let written = match db
        .store
        .set_setting(
            rung,
            SettingKey::UpstreamHops,
            serde_json::json!(2),
            Some(project.updated_at),
        )
        .await
        .expect("the merge lands")
    {
        CasOutcome::Applied(row) => row,
        CasOutcome::Stale(row) => panic!("expected Applied, got Stale({row:?})"),
    };
    let after = row(&db.pool, id).await;

    let mut changed: Vec<&str> = before
        .keys()
        .chain(after.keys())
        .map(String::as_str)
        .filter(|key| before.get(*key) != after.get(*key))
        .collect();
    changed.sort_unstable();
    changed.dedup();
    assert_eq!(
        changed,
        vec!["settings", "updated_at"],
        "the one column D7 writes, plus the migration's `BEFORE UPDATE` trigger's own"
    );

    let before_keys = settings(&before).as_object().expect("an object").clone();
    let after_keys = settings(&after).as_object().expect("an object").clone();
    assert_eq!(
        after_keys.get("upstream_hops"),
        Some(&serde_json::json!(2)),
        "the project rung writes the key `resolve_hops` reads, not the App key (flag A)"
    );
    assert_eq!(
        after_keys.len(),
        before_keys.len() + 1,
        "one key was added and none was replaced"
    );
    for (key, value) in &before_keys {
        assert_eq!(
            after_keys.get(key),
            Some(value),
            "`{key}` survived the merge unchanged"
        );
    }

    db.store
        .clear_setting(rung, SettingKey::UpstreamHops, written.updated_at)
        .await
        .expect("the clear lands");
    let cleared = row(&db.pool, id).await;
    assert_eq!(
        settings(&cleared),
        settings(&before),
        "`settings - key` puts the document back to the JSONB it found, byte for byte"
    );

    db.drop_db().await;
}
