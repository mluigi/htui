//! MOD-127 M3 T4 env presets, box edits, the executor and the box probe spec.

use super::*;

// ------------------------------------------------------------------------------------------------
// MOD-127 M3 T4: the env-preset registry and its attachments (plan D4, D5)
// ------------------------------------------------------------------------------------------------

/// A literal entry.
pub(super) fn env_literal(key: &str, value: &str) -> (String, EnvValue) {
    (key.to_owned(), EnvValue::Literal(value.to_owned()))
}

/// An entry that names a project secret.
pub(super) fn env_secret(key: &str, secret: &str) -> (String, EnvValue) {
    (key.to_owned(), EnvValue::Secret(secret.to_owned()))
}

/// An env preset request with a fresh id, no description and one literal entry.
pub(super) fn new_env_preset(name: &str) -> NewEnvPreset {
    NewEnvPreset {
        id: EnvPresetId::new(),
        name: name.to_owned(),
        description: String::new(),
        entries: vec![env_literal("RUST_LOG", "debug")],
        created_by: ids::USER,
    }
}

/// An env preset created through the store, or a panic naming the case.
pub(super) async fn made_env_preset<S: WriteStore>(case: &str, store: &S, name: &str) -> EnvPreset {
    store
        .create_env_preset(new_env_preset(name))
        .await
        .unwrap_or_else(|error| panic!("{case}: create `{name}`: {error:?}"))
}

/// The env presets' names, as listed.
pub(super) async fn env_preset_names<S: WriteStore>(case: &str, store: &S) -> Vec<String> {
    store
        .env_presets()
        .await
        .expect(case)
        .into_iter()
        .map(|row| row.name)
        .collect()
}

/// MOD-127 M3 D4: an env preset is created once, listed in name byte order, edited under
/// compare-and-set on `updated_at` (`NotFound`, then `Stale`, then `Constraint`) and deleted once.
pub(super) async fn env_preset_create_edit_delete_with_cas<S: WriteStore>(store: &S) {
    const CASE: &str = "env_preset_create_edit_delete_with_cas";
    assert!(
        store.env_presets().await.expect(CASE).is_empty(),
        "{CASE}: the demo fixture has no env preset"
    );

    let mut dev = new_env_preset("dev");
    dev.description = "Local development.".to_owned();
    dev.entries = vec![
        env_literal("RUST_LOG", "debug"),
        env_secret("DEPLOY_TOKEN", "deploy-token"),
    ];
    let created = store.create_env_preset(dev.clone()).await.expect(CASE);
    assert_eq!(
        (
            created.id,
            created.name.as_str(),
            created.description.as_str(),
            created.entries.clone(),
            created.created_by,
        ),
        (
            dev.id,
            "dev",
            "Local development.",
            dev.entries.clone(),
            ids::USER,
        ),
        "{CASE}: the row is what was asked for"
    );
    assert_eq!(
        created.created_at, created.updated_at,
        "{CASE}: both stamps are the store's clock"
    );

    let dash = made_env_preset(CASE, store, "a-b").await;
    let plain = made_env_preset(CASE, store, "ab").await;
    assert_eq!(
        env_preset_names(CASE, store).await,
        ["a-b", "ab", "dev"],
        "{CASE}: name byte order (`-` before `b`), as `COLLATE \"C\"`"
    );
    assert_eq!(
        store
            .env_presets()
            .await
            .expect(CASE)
            .into_iter()
            .find(|row| row.id == created.id),
        Some(created.clone()),
        "{CASE}: a row reads back whole"
    );

    constraint_exactly(
        CASE,
        store
            .create_env_preset(NewEnvPreset {
                name: "other".to_owned(),
                ..dev.clone()
            })
            .await,
        &already_exists("env_preset", dev.id),
        "a taken id",
    );
    constraint_exactly(
        CASE,
        store.create_env_preset(new_env_preset("dev")).await,
        &already_exists("env_preset", "dev"),
        "a taken name",
    );
    let mut stranger = new_env_preset("stranger");
    stranger.created_by = UserId::new();
    constraint_exactly(
        CASE,
        store.create_env_preset(stranger.clone()).await,
        &references_no_row("env_preset.created_by", stranger.created_by, "app_user"),
        "a created_by that names no app_user",
    );
    // The creator is judged before the id and the name.
    let mut everything_wrong = new_env_preset("dev");
    everything_wrong.id = dev.id;
    everything_wrong.created_by = stranger.created_by;
    constraint_exactly(
        CASE,
        store.create_env_preset(everything_wrong).await,
        &references_no_row("env_preset.created_by", stranger.created_by, "app_user"),
        "an unknown creator beside a taken id and a taken name",
    );
    assert_eq!(
        store.env_presets().await.expect(CASE).len(),
        3,
        "{CASE}: the refusals wrote nothing"
    );

    let edited = applied(
        CASE,
        store
            .update_env_preset(
                created.id,
                created.updated_at,
                EnvPresetPatch {
                    description: Some("Local, louder.".to_owned()),
                    entries: Some(vec![env_literal("RUST_LOG", "trace")]),
                    ..EnvPresetPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            edited.id,
            edited.name.as_str(),
            edited.description.as_str(),
            edited.entries.clone(),
            edited.created_at,
        ),
        (
            created.id,
            "dev",
            "Local, louder.",
            vec![env_literal("RUST_LOG", "trace")],
            created.created_at
        ),
        "{CASE}: the patched columns moved and the others stayed"
    );
    assert!(
        edited.updated_at > created.updated_at,
        "{CASE}: the edit moved the token"
    );

    let spent = stale(
        CASE,
        store
            .update_env_preset(
                created.id,
                created.updated_at,
                EnvPresetPatch {
                    description: Some("late".to_owned()),
                    ..EnvPresetPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        spent, edited,
        "{CASE}: a spent token finds the row as it is"
    );
    let spent_and_bad = stale(
        CASE,
        store
            .update_env_preset(
                created.id,
                created.updated_at,
                EnvPresetPatch {
                    name: Some("Not A Name".to_owned()),
                    ..EnvPresetPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        spent_and_bad, edited,
        "{CASE}: a spent token is Stale even over bad input"
    );
    not_found_on(
        CASE,
        store
            .update_env_preset(
                EnvPresetId::new(),
                created.updated_at,
                EnvPresetPatch::default(),
            )
            .await,
        "env_preset",
        "an unknown id",
    );

    let patch = EnvPresetPatch {
        entries: Some(Vec::new()),
        ..EnvPresetPatch::default()
    };
    let refusal = env_preset_patch_refusal(&edited, &patch)
        .unwrap_or_else(|| panic!("{CASE}: an empty entry list is refused"));
    constraint_exactly(
        CASE,
        store
            .update_env_preset(edited.id, edited.updated_at, patch)
            .await,
        &refusal,
        "a patch that empties the entries",
    );
    constraint_exactly(
        CASE,
        store
            .update_env_preset(
                edited.id,
                edited.updated_at,
                EnvPresetPatch {
                    name: Some("ab".to_owned()),
                    ..EnvPresetPatch::default()
                },
            )
            .await,
        &already_exists("env_preset", "ab"),
        "a rename into a taken name",
    );
    let renamed = applied(
        CASE,
        store
            .update_env_preset(
                edited.id,
                edited.updated_at,
                EnvPresetPatch {
                    name: Some("local".to_owned()),
                    ..EnvPresetPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (renamed.name.as_str(), renamed.entries.clone()),
        ("local", vec![env_literal("RUST_LOG", "trace")]),
        "{CASE}: a rename into a free name keeps the entries"
    );
    let touched = applied(
        CASE,
        store
            .update_env_preset(renamed.id, renamed.updated_at, EnvPresetPatch::default())
            .await
            .expect(CASE),
    );
    assert!(
        touched.updated_at > renamed.updated_at,
        "{CASE}: an all-`None` patch still stamps `updated_at`"
    );

    assert_eq!(
        store.delete_env_preset(dash.id).await.expect(CASE),
        0,
        "{CASE}: a preset nothing attaches takes no binding"
    );
    not_found_on(
        CASE,
        store.delete_env_preset(dash.id).await,
        "env_preset",
        "a second delete",
    );
    not_found_on(
        CASE,
        store.delete_env_preset(EnvPresetId::new()).await,
        "env_preset",
        "an unknown id",
    );
    assert_eq!(
        store
            .env_presets()
            .await
            .expect(CASE)
            .into_iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        [plain.id, touched.id],
        "{CASE}: the other two stand, in name byte order (ab, local)"
    );
}

/// MOD-127 M3 D4: every rule of the record refuses with the one sentence `model::env_preset`
/// words it in and writes nothing, on create and on edit; a name of exactly
/// [`ENV_PRESET_NAME_MAX`] bytes is taken.
pub(super) async fn env_preset_refuses_by_rule<S: WriteStore>(store: &S) {
    const CASE: &str = "env_preset_refuses_by_rule";
    let with_entries = |entries: Vec<(String, EnvValue)>| NewEnvPreset {
        entries,
        ..new_env_preset("dev")
    };
    let reserved = format!("{RESERVED_PREFIX}MODE");
    let cases: Vec<(&str, NewEnvPreset)> = vec![
        ("an upper-case name", new_env_preset("Dev")),
        ("an empty name", new_env_preset("")),
        ("a leading digit", new_env_preset("1dev")),
        ("a leading hyphen", new_env_preset("-dev")),
        ("a leading underscore", new_env_preset("_dev")),
        ("a dot", new_env_preset("de.v")),
        (
            "a name over 32 bytes",
            new_env_preset(&"a".repeat(ENV_PRESET_NAME_MAX + 1)),
        ),
        (
            "a NUL in the description",
            NewEnvPreset {
                description: "a\0b".to_owned(),
                ..new_env_preset("dev")
            },
        ),
        ("no entry", with_entries(Vec::new())),
        (
            "a key that is not an environment name",
            with_entries(vec![env_literal("1A", "x")]),
        ),
        (
            "a key with a hyphen",
            with_entries(vec![env_literal("A-B", "x")]),
        ),
        (
            "a key under the reserved prefix",
            with_entries(vec![env_literal(&reserved, "x")]),
        ),
        (
            "a key listed twice",
            with_entries(vec![
                env_literal("REGION", "eu"),
                env_literal("REGION", "us"),
            ]),
        ),
        (
            "a literal under a secret-looking key",
            with_entries(vec![env_literal("API_TOKEN", "plain")]),
        ),
        (
            "a NUL in a literal",
            with_entries(vec![env_literal("REGION", "e\0u")]),
        ),
        (
            "a secret reference that names nothing",
            with_entries(vec![env_secret("API_TOKEN", "  ")]),
        ),
    ];
    for (what, new) in cases {
        let sentence = new_env_preset_refusal(&new)
            .unwrap_or_else(|| panic!("{CASE}: the pure rule refuses {what}"));
        constraint_exactly(CASE, store.create_env_preset(new).await, &sentence, what);
    }
    assert!(
        store.env_presets().await.expect(CASE).is_empty(),
        "{CASE}: no refusal wrote a row"
    );

    let longest = store
        .create_env_preset(new_env_preset(&"a".repeat(ENV_PRESET_NAME_MAX)))
        .await
        .expect(CASE);
    assert_eq!(
        longest.name.len(),
        ENV_PRESET_NAME_MAX,
        "{CASE}: the longest name is taken"
    );

    let kept = made_env_preset(CASE, store, "dev").await;
    for (what, patch) in [
        (
            "a rename that is not a name",
            EnvPresetPatch {
                name: Some("Dev".to_owned()),
                ..EnvPresetPatch::default()
            },
        ),
        (
            "no entry",
            EnvPresetPatch {
                entries: Some(Vec::new()),
                ..EnvPresetPatch::default()
            },
        ),
        (
            "a literal under a secret-looking key",
            EnvPresetPatch {
                entries: Some(vec![env_literal("DB_PASSWORD", "plain")]),
                ..EnvPresetPatch::default()
            },
        ),
        (
            "a NUL in the description",
            EnvPresetPatch {
                description: Some("a\0b".to_owned()),
                ..EnvPresetPatch::default()
            },
        ),
    ] {
        let sentence = env_preset_patch_refusal(&kept, &patch)
            .unwrap_or_else(|| panic!("{CASE}: the pure rule refuses {what}"));
        constraint_exactly(
            CASE,
            store
                .update_env_preset(kept.id, kept.updated_at, patch)
                .await,
            &sentence,
            what,
        );
    }
    assert_eq!(
        store.env_presets().await.expect(CASE),
        [longest, kept],
        "{CASE}: no refused edit wrote anything"
    );
}

/// MOD-127 M3 D4: a preset's entries read back in the order they were written, not sorted, with
/// each secret held by its name only and keys that differ only in case kept apart; a replacing
/// edit keeps its own order.
pub(super) async fn env_preset_entries_round_trip_in_order_with_secret_names<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "env_preset_entries_round_trip_in_order_with_secret_names";
    let entries = vec![
        env_literal("ZED_MODE", "fast"),
        env_secret("DEPLOY_TOKEN", "deploy-token"),
        env_literal("REGION", "eu-west-1"),
        env_literal("region", "lower"),
        env_literal("GREETING", "naïve café = \"quoted\" \\ $HOME"),
        env_secret("_DB_PASSWORD", "db password"),
        env_literal("EMPTY", ""),
    ];
    let created = store
        .create_env_preset(NewEnvPreset {
            entries: entries.clone(),
            ..new_env_preset("ordered")
        })
        .await
        .expect(CASE);
    assert_eq!(
        created.entries, entries,
        "{CASE}: the create returns the entries as written"
    );
    let listed = store
        .env_presets()
        .await
        .expect(CASE)
        .into_iter()
        .find(|row| row.id == created.id)
        .unwrap_or_else(|| panic!("{CASE}: the preset is listed"));
    assert_eq!(listed, created, "{CASE}: the list reads the same row");
    assert_eq!(
        listed
            .entries
            .iter()
            .filter_map(|(key, value)| match value {
                EnvValue::Secret(name) => Some((key.as_str(), name.as_str())),
                EnvValue::Literal(_) => None,
            })
            .collect::<Vec<_>>(),
        [
            ("DEPLOY_TOKEN", "deploy-token"),
            ("_DB_PASSWORD", "db password")
        ],
        "{CASE}: a secret is held by its name"
    );

    let reordered = vec![
        env_literal("REGION", "us-east-1"),
        env_secret("DEPLOY_TOKEN", "deploy-token"),
        env_literal("ZED_MODE", "slow"),
    ];
    let edited = applied(
        CASE,
        store
            .update_env_preset(
                created.id,
                created.updated_at,
                EnvPresetPatch {
                    entries: Some(reordered.clone()),
                    ..EnvPresetPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        edited.entries, reordered,
        "{CASE}: an edit replaces the list whole, in its own order"
    );

    let listed_again = store.env_presets().await.expect(CASE);
    assert_eq!(
        listed_again,
        [edited],
        "{CASE}: the list reads the edited row"
    );
}

/// MOD-127 M3 D5: an env preset attaches, changes and detaches at each of the five levels under
/// compare-and-set (`None` means "I expect no row"), each row lists at its own home with its kind,
/// and an unknown preset is `NotFound`.
pub(super) async fn env_preset_binding_attach_change_detach_at_each_level<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "env_preset_binding_attach_change_detach_at_each_level";
    let preset = made_env_preset(CASE, store, "dev").await;
    let target = BindingRef::EnvPreset(preset.id);
    let global_before = store.skill_bindings(BindingHome::Global).await.expect(CASE);

    not_found_on(
        CASE,
        store
            .set_skill_binding(
                BindingKey::global(BindingRef::EnvPreset(EnvPresetId::new())),
                None,
                BindingChange::Attach(attachment(Activation::Always, 0)),
            )
            .await,
        "env_preset",
        "an unknown env preset",
    );

    for (level, (key, home)) in entry_levels(target).into_iter().enumerate() {
        let what = format!("level {level}");
        let row = applied(
            CASE,
            store
                .set_skill_binding(
                    key,
                    None,
                    BindingChange::Attach(attachment(Activation::Always, 0)),
                )
                .await
                .expect(CASE),
        )
        .unwrap_or_else(|| panic!("{CASE}: {what}: an attach carries its row"));
        assert_eq!(
            (
                row.target,
                row.workspace_id,
                row.project_id,
                row.item_kind_id,
                row.phase_id,
                row.pinned_version,
                row.activation,
                row.level(),
            ),
            (
                target,
                key.workspace,
                key.project,
                key.item_kind,
                key.phase,
                None,
                Activation::Always,
                key.level(),
            ),
            "{CASE}: {what}: the row sits at its key"
        );
        assert_eq!(
            entry_rows_at(CASE, store, home, target).await,
            std::slice::from_ref(&row),
            "{CASE}: {what}: the home lists it"
        );
        let again = stale(
            CASE,
            store
                .set_skill_binding(
                    key,
                    None,
                    BindingChange::Attach(attachment(Activation::Off, 0)),
                )
                .await
                .expect(CASE),
        );
        assert_eq!(
            again.as_ref(),
            Some(&row),
            "{CASE}: {what}: `None` finds the row"
        );
        let off = applied(
            CASE,
            store
                .set_skill_binding(
                    key,
                    Some(row.updated_at),
                    BindingChange::Attach(attachment(Activation::Off, 0)),
                )
                .await
                .expect(CASE),
        )
        .unwrap_or_else(|| panic!("{CASE}: {what}: a change carries its row"));
        assert_eq!(
            (off.id, off.activation),
            (row.id, Activation::Off),
            "{CASE}: {what}: a change keeps the id and lands"
        );
        assert!(
            off.updated_at > row.updated_at,
            "{CASE}: {what}: the change moved the token"
        );
        let spent = stale(
            CASE,
            store
                .set_skill_binding(key, Some(row.updated_at), BindingChange::Detach)
                .await
                .expect(CASE),
        );
        assert_eq!(
            spent.as_ref(),
            Some(&off),
            "{CASE}: {what}: a spent token finds the changed row"
        );
        assert_eq!(
            applied(
                CASE,
                store
                    .set_skill_binding(key, Some(off.updated_at), BindingChange::Detach)
                    .await
                    .expect(CASE),
            ),
            None,
            "{CASE}: {what}: a detach carries no row"
        );
        assert!(
            entry_rows_at(CASE, store, home, target).await.is_empty(),
            "{CASE}: {what}: the row is gone"
        );
    }
    assert_eq!(
        store.skill_bindings(BindingHome::Global).await.expect(CASE),
        global_before,
        "{CASE}: no other row moved"
    );
}

/// MOD-127 M3 D5: an env preset attachment has `mcp_server`'s shape: no versions, no `glob`
/// activation, no globs or languages, a non-negative position, each refusal in the kind's own
/// words and writing nothing; a spent token is `Stale` before the input is judged.
pub(super) async fn an_env_preset_binding_refuses_pin_and_glob<S: WriteStore>(store: &S) {
    const CASE: &str = "an_env_preset_binding_refuses_pin_and_glob";
    let preset = made_env_preset(CASE, store, "dev").await;
    let target = BindingRef::EnvPreset(preset.id);
    let key = BindingKey::project(target, ids::PROJECT_HTUI);
    let home = BindingHome::Project(ids::PROJECT_HTUI);
    let kind = BindingKind::EnvPreset;
    assert_eq!(
        binding_has_no_versions(kind),
        "an env_preset attachment has no versions, so it cannot be pinned",
        "{CASE}: the kind's own sentence"
    );
    for (what, attachment, sentence) in [
        (
            "a pin",
            Attachment {
                pinned_version: Some(1),
                ..attachment(Activation::Always, 0)
            },
            binding_has_no_versions(kind),
        ),
        (
            "glob activation",
            Attachment {
                globs: vec!["**/*.rs".to_owned()],
                ..attachment(Activation::Glob, 0)
            },
            binding_never_globs(kind),
        ),
        (
            "globs under always",
            Attachment {
                globs: vec!["**/*.rs".to_owned()],
                ..attachment(Activation::Always, 0)
            },
            binding_has_no_globs(kind),
        ),
        (
            "languages under off",
            Attachment {
                languages: vec!["rust".to_owned()],
                ..attachment(Activation::Off, 0)
            },
            binding_has_no_globs(kind),
        ),
        (
            "a negative position",
            attachment(Activation::Always, -1),
            negative_position(-1),
        ),
    ] {
        constraint_exactly(
            CASE,
            store
                .set_skill_binding(key, None, BindingChange::Attach(attachment))
                .await,
            &sentence,
            what,
        );
    }
    assert!(
        entry_rows_at(CASE, store, home, target).await.is_empty(),
        "{CASE}: no refusal wrote a row"
    );

    let row = applied(
        CASE,
        store
            .set_skill_binding(
                key,
                None,
                BindingChange::Attach(attachment(Activation::Always, 0)),
            )
            .await
            .expect(CASE),
    )
    .expect("an attach carries its row");
    let pinned = || {
        BindingChange::Attach(Attachment {
            pinned_version: Some(1),
            ..attachment(Activation::Always, 0)
        })
    };
    let spent = stale(
        CASE,
        store
            .set_skill_binding(key, None, pinned())
            .await
            .expect(CASE),
    );
    assert_eq!(
        spent.as_ref(),
        Some(&row),
        "{CASE}: a spent token is Stale before the input is judged"
    );
    constraint_exactly(
        CASE,
        store
            .set_skill_binding(key, Some(row.updated_at), pinned())
            .await,
        &binding_has_no_versions(kind),
        "a pin on a change",
    );
    assert_eq!(
        entry_rows_at(CASE, store, home, target).await,
        [row],
        "{CASE}: the refused change left the row"
    );
}

/// MOD-127 M3 D4: `toolbox_binding.ref_id` has no foreign key, so deleting an env preset takes
/// its own attachments at every level, reports how many, and leaves the other preset's, a
/// command's that holds the same id (the binding key carries the kind, D1) and the skills'.
pub(super) async fn deleting_an_env_preset_takes_its_bindings<S: WriteStore>(store: &S) {
    const CASE: &str = "deleting_an_env_preset_takes_its_bindings";
    let doomed = made_env_preset(CASE, store, "doomed").await;
    let other = made_env_preset(CASE, store, "other").await;
    // One id, two kinds: only `skill` and `mcp_server` ids are kept disjoint (M2 R1).
    let twin = store
        .create_command(NewCommand {
            id: CommandId::from_uuid(doomed.id.as_uuid()),
            ..new_command("twin")
        })
        .await
        .expect(CASE);
    let global_before = store.skill_bindings(BindingHome::Global).await.expect(CASE);
    let project_before = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect(CASE);
    let attach_all = |target: BindingRef| async move {
        for (key, _) in entry_levels(target) {
            applied(
                CASE,
                store
                    .set_skill_binding(
                        key,
                        None,
                        BindingChange::Attach(attachment(Activation::Always, 0)),
                    )
                    .await
                    .expect(CASE),
            );
        }
    };
    let doomed_target = BindingRef::EnvPreset(doomed.id);
    let other_target = BindingRef::EnvPreset(other.id);
    let twin_target = BindingRef::Command(twin.id);
    for target in [doomed_target, other_target, twin_target] {
        attach_all(target).await;
    }
    assert_eq!(
        store.delete_env_preset(doomed.id).await.expect(CASE),
        5,
        "{CASE}: the five attachments went with the preset"
    );
    for (_, home) in entry_levels(doomed_target) {
        assert!(
            entry_rows_at(CASE, store, home, doomed_target)
                .await
                .is_empty(),
            "{CASE}: nothing names the deleted preset at {home:?}"
        );
    }
    for target in [other_target, twin_target] {
        for (_, home) in entry_levels(target) {
            assert_eq!(
                entry_rows_at(CASE, store, home, target).await.len(),
                entry_levels(target)
                    .iter()
                    .filter(|(_, level_home)| *level_home == home)
                    .count(),
                "{CASE}: {target:?} keeps its rows at {home:?}"
            );
        }
    }
    let mut left_global = store.skill_bindings(BindingHome::Global).await.expect(CASE);
    left_global.retain(|row| row.target != other_target && row.target != twin_target);
    assert_eq!(left_global, global_before, "{CASE}: the skill rows stand");
    let mut left_project = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect(CASE);
    left_project.retain(|row| row.target != other_target && row.target != twin_target);
    assert_eq!(
        left_project, project_before,
        "{CASE}: a project's skill rows stand"
    );
    assert_eq!(
        store
            .commands()
            .await
            .expect(CASE)
            .into_iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        [twin.id],
        "{CASE}: the command of the same id stands"
    );

    let revived = store
        .create_env_preset(NewEnvPreset {
            id: doomed.id,
            ..new_env_preset("doomed")
        })
        .await
        .expect(CASE);
    applied(
        CASE,
        store
            .set_skill_binding(
                BindingKey::global(BindingRef::EnvPreset(revived.id)),
                None,
                BindingChange::Attach(attachment(Activation::Always, 0)),
            )
            .await
            .expect(CASE),
    );
}

/// MOD-127 M3 R1: a command or env preset may hold another kind's id (only `skill` and
/// `mcp_server` ids are kept disjoint), so `(ref_id, item_kind_id, phase_id)` ties across kinds;
/// the kind, in byte order, breaks the tie. Attached skill first, the rows still list `command`,
/// `env_preset`, `skill`.
pub(super) async fn bindings_of_one_id_list_in_kind_order<S: WriteStore>(store: &S) {
    const CASE: &str = "bindings_of_one_id_list_in_kind_order";
    let (skill, _) = store
        .create_skill(new_skill("shared", "Share an id."))
        .await
        .expect(CASE);
    let shared = skill.id.as_uuid();
    let preset = store
        .create_env_preset(NewEnvPreset {
            id: EnvPresetId::from_uuid(shared),
            ..new_env_preset("shared")
        })
        .await
        .expect(CASE);
    let command = store
        .create_command(NewCommand {
            id: CommandId::from_uuid(shared),
            ..new_command("shared")
        })
        .await
        .expect(CASE);
    let skill_target = BindingRef::Skill(skill.id);
    let preset_target = BindingRef::EnvPreset(preset.id);
    let command_target = BindingRef::Command(command.id);
    for target in [skill_target, preset_target, command_target] {
        applied(
            CASE,
            store
                .set_skill_binding(
                    BindingKey::project(target, ids::PROJECT_HTUI),
                    None,
                    BindingChange::Attach(attachment(Activation::Always, 0)),
                )
                .await
                .expect(CASE),
        );
    }
    let listed: Vec<BindingRef> = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect(CASE)
        .into_iter()
        .filter(|row| row.target.as_uuid() == shared)
        .map(|row| row.target)
        .collect();
    assert_eq!(
        listed,
        [command_target, preset_target, skill_target],
        "{CASE}: one id at one home and level lists in kind byte order"
    );
}

/// A [`BoxEdit`] that writes `declared_tags` and leaves `quirks` alone.
pub(super) fn tags_edit(tags: &[&str]) -> BoxEdit {
    BoxEdit {
        declared_tags: Some(tags.iter().map(|tag| (*tag).to_owned()).collect()),
        quirks: None,
        executor: None,
    }
}

/// `row` with the four columns `edit_box` writes set to `like`'s, so that comparing the result
/// with `like` checks every column the editors never own.
pub(super) fn masked_edit(row: &BoxRow, like: &BoxRow) -> BoxRow {
    BoxRow {
        declared_tags: like.declared_tags.clone(),
        quirks: like.quirks.clone(),
        edit_version: like.edit_version,
        updated_at: like.updated_at,
        ..row.clone()
    }
}

/// MOD-7 milestone 2 (D41): `edit_box` is a compare-and-set on `box.edit_version`. An edit on the
/// current token writes the columns it names, sorted and deduplicated for the tags, stored as given
/// for the quirks, and moves the token by one and `updated_at`; an edit naming neither column
/// still moves the token. `Some` of an empty list or text clears the column; only `None` leaves
/// it. A spent token is `Stale` with the row as it is now and writes nothing; an unknown box is
/// `NotFound`. No column a probe, registration or the settings writer owns
/// moves, and neither do the box's tools or recorded spec digest.
///
/// What the generic suite cannot show is delegated by name. A reconnect (registration is not a
/// trait method) leaves the token and the edited columns alone:
/// `box_identity.rs::a_reconnect_leaves_edit_version_and_the_edited_fields_alone`. Another
/// user's box is `NotFound`, which the demo fixture has no second user to show:
/// `box_identity.rs::another_users_box_is_not_found_by_edit_box` on Postgres and
/// `edit_box_refuses_another_user_s_box_as_not_found` on `MemStore`.
pub(super) async fn edit_box_is_cas_on_edit_version<S: WriteStore>(store: &S) {
    const CASE: &str = "edit_box_is_cas_on_edit_version";
    let fixture = fixture_box();
    let before = store.boxes().await.expect(CASE);
    assert_eq!(before.len(), 1, "{CASE}: the fixture user has one box");
    assert_eq!(
        before[0].row.edit_version, 0,
        "{CASE}: the fixture box has never been edited"
    );

    let first = store
        .edit_box(ids::BOX, 0, tags_edit(&["heavy_build", "gpu", "gpu"]))
        .await
        .expect(CASE);
    let CasOutcome::Applied(first) = first else {
        panic!("{CASE}: the current token applies, got {first:?}");
    };
    assert_eq!(first.edit_version, 1, "{CASE}: the token moves by one");
    assert_eq!(
        first.declared_tags,
        ["gpu", "heavy_build"],
        "{CASE}: the tags are stored sorted and deduplicated"
    );
    assert_eq!(first.quirks, "", "{CASE}: a `None` quirks keeps the column");
    assert!(
        first.updated_at > fixture.updated_at,
        "{CASE}: updated_at moves, as the BEFORE UPDATE trigger moves it"
    );
    assert_eq!(
        masked_edit(&first, &fixture),
        fixture,
        "{CASE}: no column but the edited ones, the token and updated_at moves (MOD-2 D74)"
    );
    let after = store.boxes().await.expect(CASE);
    assert_eq!(after.len(), 1, "{CASE}: still one box");
    assert_eq!(
        after[0].row, first,
        "{CASE}: boxes() reads the row as written"
    );
    assert_eq!(
        after[0].tools, before[0].tools,
        "{CASE}: the box's tools are not the editor's"
    );
    assert_eq!(
        after[0].probe_spec_digest, before[0].probe_spec_digest,
        "{CASE}: the recorded spec digest is not the editor's"
    );

    let quirks = "line one\nline two";
    let second = store
        .edit_box(
            ids::BOX,
            1,
            BoxEdit {
                declared_tags: None,
                quirks: Some(quirks.to_owned()),
                executor: None,
            },
        )
        .await
        .expect(CASE);
    let CasOutcome::Applied(second) = second else {
        panic!("{CASE}: the moved token applies, got {second:?}");
    };
    assert_eq!(second.edit_version, 2, "{CASE}: the token moves again");
    assert_eq!(
        second.quirks, quirks,
        "{CASE}: the quirks are stored byte for byte, newline included"
    );
    assert_eq!(
        second.declared_tags, first.declared_tags,
        "{CASE}: a `None` tag list keeps the column"
    );

    let third = store
        .edit_box(ids::BOX, 2, BoxEdit::default())
        .await
        .expect(CASE);
    let CasOutcome::Applied(third) = third else {
        panic!("{CASE}: an empty edit on the current token applies, got {third:?}");
    };
    assert_eq!(
        third.edit_version, 3,
        "{CASE}: an edit naming no column still moves the token"
    );
    assert_eq!(
        BoxRow {
            updated_at: second.updated_at,
            edit_version: second.edit_version,
            ..third.clone()
        },
        second,
        "{CASE}: an empty edit moves nothing but the token and updated_at"
    );

    let settled = store.boxes().await.expect(CASE);
    let spent = store
        .edit_box(ids::BOX, 1, tags_edit(&["x"]))
        .await
        .expect(CASE);
    let CasOutcome::Stale(current) = spent else {
        panic!("{CASE}: a spent token is Stale, got {spent:?}");
    };
    assert_eq!(
        current.edit_version, 3,
        "{CASE}: Stale carries the current token"
    );
    assert_eq!(
        current, settled[0].row,
        "{CASE}: Stale carries the row as it is now"
    );
    assert_eq!(
        store.boxes().await.expect(CASE),
        settled,
        "{CASE}: a spent token writes nothing"
    );

    let unknown = store.edit_box(BoxId::new(), 0, tags_edit(&["x"])).await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "box", .. })),
        "{CASE}: an unknown box is NotFound, got {unknown:?}"
    );

    // What the section sends when a user deletes every tag and empties the quirks.
    let cleared = store
        .edit_box(
            ids::BOX,
            3,
            BoxEdit {
                declared_tags: Some(Vec::new()),
                quirks: Some(String::new()),
                executor: None,
            },
        )
        .await
        .expect(CASE);
    let CasOutcome::Applied(cleared) = cleared else {
        panic!("{CASE}: clearing on the current token applies, got {cleared:?}");
    };
    assert_eq!(cleared.edit_version, 4, "{CASE}: a clear moves the token");
    assert!(
        cleared.declared_tags.is_empty(),
        "{CASE}: `Some(empty)` clears the tags; only `None` leaves them"
    );
    assert_eq!(
        cleared.quirks, "",
        "{CASE}: `Some(\"\")` clears the quirks; only `None` leaves them"
    );
    assert_eq!(
        store.boxes().await.expect(CASE)[0].row,
        cleared,
        "{CASE}: boxes() reads the cleared row as written"
    );
}

/// MOD-7 milestone 2 (D39, D41): a box probe between an editor's read and its write does not
/// stale the editor, because the probe never writes `edit_version`; and the edit then leaves the
/// probe's columns, tools and spec digest as the probe wrote them. This is the in-trait half of
/// "a reconnect cannot stale an open editor"; registration is not a trait method, so its half is
/// the Postgres test the doc of the case above names.
pub(super) async fn edit_box_survives_a_probe_between_read_and_write<S: WriteStore>(store: &S) {
    const CASE: &str = "edit_box_survives_a_probe_between_read_and_write";
    let token = store.boxes().await.expect(CASE)[0].row.edit_version;
    assert_eq!(token, 0, "{CASE}: the fixture box has never been edited");

    let probe = box_probe(
        ids::BOX,
        probe_clock(0),
        vec![probed_tool("cargo", "1.0")],
        "between",
    );
    store.record_box_probe(&probe).await.expect(CASE);

    let edited = store
        .edit_box(ids::BOX, token, tags_edit(&["gpu", "heavy_build"]))
        .await
        .expect(CASE);
    let CasOutcome::Applied(row) = edited else {
        panic!("{CASE}: a probe does not spend the token, got {edited:?}");
    };
    assert_eq!(
        row.edit_version,
        token + 1,
        "{CASE}: the token moves by one"
    );
    assert_eq!(
        row.declared_tags,
        ["gpu", "heavy_build"],
        "{CASE}: the edit is written"
    );
    assert_eq!(
        row.os_version, "os between",
        "{CASE}: the probe's os_version stays"
    );
    assert_eq!(
        row.probed_tags, probe.probed_tags,
        "{CASE}: the probe's probed_tags stay"
    );
    assert_eq!(
        row.htui_version, probe.htui_version,
        "{CASE}: the probe's htui_version stays"
    );
    assert_eq!(
        row.last_probed_at,
        Some(probe_clock(0)),
        "{CASE}: the probe's instant stays"
    );

    let records = store.boxes().await.expect(CASE);
    assert_eq!(records.len(), 1, "{CASE}: the fixture user has one box");
    assert_eq!(
        records[0]
            .tools
            .iter()
            .map(|tool| (tool.name.as_str(), tool.version.as_str()))
            .collect::<Vec<_>>(),
        [("cargo", "1.0")],
        "{CASE}: the probe's tool set stays"
    );
    assert_eq!(
        records[0].probe_spec_digest.as_deref(),
        Some(crate::prompt::digest::sha256_hex("between").as_str()),
        "{CASE}: the probe's spec digest stays"
    );
}

/// MOD-7 milestone 2 (D41, D42, D55): a tag the declared-tag rule refuses is a `Constraint`
/// carrying the rule's own sentence, and writes nothing, not even the token. The refusal comes
/// last: a spent token with a refused tag is `Stale`, and an unknown box with one is `NotFound`.
pub(super) async fn edit_box_refuses_an_invalid_tag<S: WriteStore>(store: &S) {
    const CASE: &str = "edit_box_refuses_an_invalid_tag";
    let before = store.boxes().await.expect(CASE);
    assert_eq!(
        before[0].row.edit_version, 0,
        "{CASE}: the fixture box has never been edited"
    );

    let refused = store.edit_box(ids::BOX, 0, tags_edit(&["GPU"])).await;
    let sentence = canonical_declared_tags(&["GPU".to_owned()])
        .expect_err("the rule refuses an upper-case tag");
    match refused {
        Err(StoreError::Constraint(said)) => assert_eq!(
            said, sentence,
            "{CASE}: the refusal is the declared-tag rule's own sentence"
        ),
        other => panic!("{CASE}: an upper-case tag is a Constraint, got {other:?}"),
    }
    assert_eq!(
        store.boxes().await.expect(CASE),
        before,
        "{CASE}: the refused edit wrote nothing, the token included"
    );

    let valid = store
        .edit_box(ids::BOX, 0, tags_edit(&["gpu"]))
        .await
        .expect(CASE);
    let CasOutcome::Applied(valid) = valid else {
        panic!("{CASE}: a valid edit on the current token applies, got {valid:?}");
    };
    assert_eq!(
        valid.edit_version, 1,
        "{CASE}: the valid edit moves the token"
    );

    let spent = store.edit_box(ids::BOX, 0, tags_edit(&["bad tag"])).await;
    assert!(
        matches!(&spent, Ok(CasOutcome::Stale(row)) if row.edit_version == 1),
        "{CASE}: a spent token wins over a refused tag, got {spent:?}"
    );

    let unknown = store.edit_box(BoxId::new(), 0, tags_edit(&["BAD"])).await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "box", .. })),
        "{CASE}: an unknown box wins over a refused tag, got {unknown:?}"
    );
}

/// A [`BoxEdit`] that writes `box.settings.executor` and leaves both columns alone.
pub(super) fn executor_edit(executor: Executor) -> BoxEdit {
    BoxEdit {
        declared_tags: None,
        quirks: None,
        executor: Some(executor),
    }
}

/// The demo box's `box.settings` blob, as [`WriteStore::boxes`] reads it now.
pub(super) async fn demo_box_settings<S: WriteStore>(store: &S, case: &str) -> Value {
    store
        .boxes()
        .await
        .expect(case)
        .into_iter()
        .find(|record| record.row.id == ids::BOX)
        .unwrap_or_else(|| panic!("{case}: the fixture has its box"))
        .row
        .settings
}

/// MOD-41 plan D10: `edit_box` writes `box.settings.executor` key by key under the
/// `edit_version` compare-and-set, and every other key of the blob survives. The demo box's blob
/// is `{"max_concurrent_items": 2}`; a three-key blob is
/// `pg_criteria.rs::edit_box_keeps_every_other_settings_key` on Postgres and
/// `edit_box_keeps_every_other_settings_key_in_memory` on `MemStore`, because nothing on the trait
/// writes an arbitrary key to seed one.
pub(super) async fn edit_box_writes_the_executor_and_keeps_every_other_setting<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "edit_box_writes_the_executor_and_keeps_every_other_setting";
    let before = demo_box_settings(store, CASE).await;
    assert_eq!(
        before,
        json!({"max_concurrent_items": 2}),
        "{CASE}: the demo box's blob"
    );

    let worker = store
        .edit_box(ids::BOX, 0, executor_edit(Executor::Worker))
        .await
        .expect(CASE);
    let CasOutcome::Applied(worker) = worker else {
        panic!("{CASE}: an executor edit on the current token applies, got {worker:?}");
    };
    assert_eq!(worker.edit_version, 1, "{CASE}: the edit moves the token");
    assert_eq!(
        worker.settings,
        json!({"max_concurrent_items": 2, "executor": "worker"}),
        "{CASE}: the executor is written and `max_concurrent_items` survives"
    );
    assert_eq!(
        demo_box_settings(store, CASE).await,
        worker.settings,
        "{CASE}: the applied row is what a read answers"
    );

    let tui = store
        .edit_box(ids::BOX, worker.edit_version, executor_edit(Executor::Tui))
        .await
        .expect(CASE);
    let CasOutcome::Applied(tui) = tui else {
        panic!("{CASE}: an edit on the new token applies, got {tui:?}");
    };
    assert_eq!(
        tui.edit_version, 2,
        "{CASE}: the second edit moves the token"
    );
    assert_eq!(
        tui.settings,
        json!({"max_concurrent_items": 2, "executor": "tui"}),
        "{CASE}: the executor is overwritten, `max_concurrent_items` still survives"
    );
    assert_eq!(
        Executor::of(&tui.settings),
        Executor::Tui,
        "{CASE}: I-1's reading of the written blob"
    );
}

/// MOD-41 plan D10: an [`Executor::Other`] is refused with [`EXECUTOR_MUST_BE_KNOWN`] and writes
/// nothing, the token included. Precedence stays `NotFound`, `Stale`, `Constraint`: with a spent
/// token the answer is `Stale`, and an unknown box is `NotFound`.
pub(super) async fn an_unknown_executor_is_refused_and_writes_nothing<S: WriteStore>(store: &S) {
    const CASE: &str = "an_unknown_executor_is_refused_and_writes_nothing";
    let container = || executor_edit(Executor::Other("container".to_owned()));
    let before = store.boxes().await.expect(CASE);

    let refused = store.edit_box(ids::BOX, 0, container()).await;
    match refused {
        Err(StoreError::Constraint(said)) => assert_eq!(
            said, EXECUTOR_MUST_BE_KNOWN,
            "{CASE}: the refusal is the shared sentence"
        ),
        other => panic!("{CASE}: an unknown executor is a Constraint, got {other:?}"),
    }
    assert_eq!(
        store.boxes().await.expect(CASE),
        before,
        "{CASE}: the refused edit wrote nothing, the token included"
    );

    let applied = store
        .edit_box(ids::BOX, 0, executor_edit(Executor::Worker))
        .await
        .expect(CASE);
    assert!(
        matches!(&applied, CasOutcome::Applied(row) if row.edit_version == 1),
        "{CASE}: a known executor on the current token applies, got {applied:?}"
    );
    let after = store.boxes().await.expect(CASE);

    let spent = store.edit_box(ids::BOX, 0, container()).await;
    assert!(
        matches!(&spent, Ok(CasOutcome::Stale(row)) if row.edit_version == 1),
        "{CASE}: a spent token wins over an unknown executor, got {spent:?}"
    );
    let unknown = store.edit_box(BoxId::new(), 0, container()).await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "box", .. })),
        "{CASE}: an unknown box wins over an unknown executor, got {unknown:?}"
    );
    assert_eq!(
        store.boxes().await.expect(CASE),
        after,
        "{CASE}: neither refusal wrote anything"
    );
}

/// MOD-41 plan D10 (blueprint F-37): two executor edits from one token are a compare-and-set.
/// The first applies; the second is `Stale` carrying the first's row, and the blob holds the
/// first's executor only.
pub(super) async fn an_executor_edit_is_a_compare_and_set<S: WriteStore>(store: &S) {
    const CASE: &str = "an_executor_edit_is_a_compare_and_set";
    let first = store
        .edit_box(ids::BOX, 0, executor_edit(Executor::Worker))
        .await
        .expect(CASE);
    let CasOutcome::Applied(first) = first else {
        panic!("{CASE}: the first edit from the token applies, got {first:?}");
    };

    let second = store
        .edit_box(ids::BOX, 0, executor_edit(Executor::Tui))
        .await
        .expect(CASE);
    let CasOutcome::Stale(current) = second else {
        panic!("{CASE}: the second edit from the same token is stale, got {second:?}");
    };
    assert_eq!(
        current, first,
        "{CASE}: `Stale` carries the first edit's row"
    );
    assert_eq!(
        Executor::of(&demo_box_settings(store, CASE).await),
        Executor::Worker,
        "{CASE}: the blob holds the first edit's executor only"
    );
}

/// The terraform overlay the two `box_probe_spec` cases store first: an object the probe accepts.
pub(super) fn terraform_overlay() -> Value {
    json!({"tools": {"terraform": {"kind": "path", "names": ["terraform"]}}})
}

/// MOD-51 plan D2, D7: [`WriteStore::set_box_probe_spec`] is a compare-and-set on the row's
/// `updated_at`. "Expect no row" inserts once and is `Stale` over a row; a token updates once and
/// is spent after; a delete under the current token clears; a token whose row is gone is
/// `Stale(None)`, never `NotFound`; and no `SettingKey` row moves.
///
/// The second overlay (`{"nope": 1}`) is an object the probe refuses (unknown key), and the store
/// stores it: the store checks only the shape (plan requirement 4). No fixture holds a float or a
/// duplicate key, because Postgres' `JSONB` would round-trip neither byte for byte.
pub(super) async fn box_probe_spec_is_cas_on_updated_at<S: WriteStore>(store: &S) {
    const CASE: &str = "box_probe_spec_is_cas_on_updated_at";
    let a = terraform_overlay();
    let b = json!({"nope": 1});
    let c = json!({"gpu_vendors": []});

    // (0) Postgres' `0002` seeds only `SettingKey` rows, and `MemStore` loads none.
    assert_eq!(
        store.box_probe_spec().await.expect(CASE),
        None,
        "{CASE}: the fixture holds no box_probe_spec row"
    );
    let before = store
        .setting(SettingRung::App, SettingKey::TokenBudget)
        .await
        .expect(CASE);

    // (1) "Expect no row" over no row inserts.
    let row1 = applied(
        CASE,
        store
            .set_box_probe_spec(Some(a.clone()), None)
            .await
            .expect(CASE),
    )
    .expect("an applied insert carries the row");
    assert_eq!(
        row1.value,
        Some(a.clone()),
        "{CASE}: the insert answers the value as stored"
    );
    assert_eq!(
        store.box_probe_spec().await.expect(CASE),
        Some(row1.clone()),
        "{CASE}: the read-back is the row the insert returned"
    );

    // (2) "Expect no row" over a row is a miss carrying the row, never an overwrite.
    assert_eq!(
        stale(
            CASE,
            store
                .set_box_probe_spec(Some(b.clone()), None)
                .await
                .expect(CASE)
        ),
        Some(row1.clone()),
        "{CASE}: an insert over a row is Stale carrying it"
    );
    assert_eq!(
        store.box_probe_spec().await.expect(CASE),
        Some(row1.clone()),
        "{CASE}: the missed insert wrote nothing"
    );

    // (3) The current token updates, even to an object the probe would refuse.
    let row2 = applied(
        CASE,
        store
            .set_box_probe_spec(Some(b.clone()), Some(row1.updated_at))
            .await
            .expect(CASE),
    )
    .expect("an applied update carries the row");
    assert_eq!(
        row2.value,
        Some(b.clone()),
        "{CASE}: the update answers the new value"
    );
    assert!(
        row2.updated_at > row1.updated_at,
        "{CASE}: the update moves the token forward ({} then {}); a clock that cannot tell two \
         back-to-back writes apart cannot run this case",
        row1.updated_at,
        row2.updated_at
    );
    assert_eq!(
        store.box_probe_spec().await.expect(CASE),
        Some(row2.clone()),
        "{CASE}: the read-back is the row the update returned"
    );

    // (4) The spent token misses, for an update and for a delete alike.
    for (label, overlay) in [("an update", Some(c.clone())), ("a delete", None)] {
        assert_eq!(
            stale(
                CASE,
                store
                    .set_box_probe_spec(overlay, Some(row1.updated_at))
                    .await
                    .expect(CASE)
            ),
            Some(row2.clone()),
            "{CASE}: {label} under a spent token is Stale carrying the row as it is now"
        );
    }
    assert_eq!(
        store.box_probe_spec().await.expect(CASE),
        Some(row2.clone()),
        "{CASE}: the spent token wrote nothing"
    );

    // (5) A delete under the current token clears the row.
    assert_eq!(
        applied(
            CASE,
            store
                .set_box_probe_spec(None, Some(row2.updated_at))
                .await
                .expect(CASE)
        ),
        None,
        "{CASE}: a delete under the current token is Applied(None)"
    );
    assert_eq!(
        store.box_probe_spec().await.expect(CASE),
        None,
        "{CASE}: the cleared row is gone"
    );

    // (6) A token whose row is gone is a miss like a spent one (MOD-7 D48), not `NotFound`.
    for (label, overlay) in [("an update", Some(c.clone())), ("a delete", None)] {
        let gone = store
            .set_box_probe_spec(overlay, Some(row2.updated_at))
            .await;
        assert!(
            matches!(gone, Ok(CasOutcome::Stale(None))),
            "{CASE}: {label} under the token of a deleted row is Stale(None), got {gone:?}"
        );
    }
    assert_eq!(
        store.box_probe_spec().await.expect(CASE),
        None,
        "{CASE}: a miss over no row wrote nothing"
    );

    // (7) "Expect no row" inserts again after the clear.
    let row3 = applied(
        CASE,
        store
            .set_box_probe_spec(Some(c.clone()), None)
            .await
            .expect(CASE),
    )
    .expect("an applied insert carries the row");
    assert_eq!(
        row3.value,
        Some(c),
        "{CASE}: the insert after a clear stores its value"
    );
    assert_eq!(
        store.box_probe_spec().await.expect(CASE),
        Some(row3),
        "{CASE}: the read-back is the re-inserted row"
    );

    // (8) The overlay row is not a `SettingKey` row, and none of those moved.
    assert_eq!(
        store
            .setting(SettingRung::App, SettingKey::TokenBudget)
            .await
            .expect(CASE),
        before,
        "{CASE}: no SettingKey row moved"
    );
}

/// MOD-51 plan D2, D7: [`WriteStore::set_box_probe_spec`]'s two refusals, decided before any
/// read. An overlay that is not a JSON object is [`BOX_PROBE_SPEC_NOT_AN_OBJECT`] whatever the
/// token says, current or spent; a clear with no token is [`BOX_PROBE_SPEC_CLEAR_NEEDS_A_TOKEN`]
/// whether a row exists or not. Neither writes anything.
pub(super) async fn set_box_probe_spec_refuses_a_non_object_and_a_clear_without_a_token<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "set_box_probe_spec_refuses_a_non_object_and_a_clear_without_a_token";
    let refused =
        |label: &str, outcome: Result<CasOutcome<Option<StoredSetting>>, StoreError>| match outcome
        {
            Err(StoreError::Constraint(said)) => said,
            other => panic!("{CASE}: {label} is a Constraint, got {other:?}"),
        };

    // Over no row.
    for (label, value) in [("a number", json!(42)), ("an array", json!(["x"]))] {
        assert_eq!(
            refused(label, store.set_box_probe_spec(Some(value), None).await),
            BOX_PROBE_SPEC_NOT_AN_OBJECT,
            "{CASE}: {label} over no row is refused with the shape sentence"
        );
    }
    assert_eq!(
        refused(
            "a clear with no token over no row",
            store.set_box_probe_spec(None, None).await
        ),
        BOX_PROBE_SPEC_CLEAR_NEEDS_A_TOKEN,
        "{CASE}: a clear with no token over no row is refused with the token sentence"
    );
    assert_eq!(
        store.box_probe_spec().await.expect(CASE),
        None,
        "{CASE}: no refusal over no row wrote anything"
    );

    // Over a row: the refusals win over a current token and over a spent one.
    let row = applied(
        CASE,
        store
            .set_box_probe_spec(Some(terraform_overlay()), None)
            .await
            .expect(CASE),
    )
    .expect("an applied insert carries the row");
    assert_eq!(
        refused(
            "a string under the current token",
            store
                .set_box_probe_spec(Some(json!("x")), Some(row.updated_at))
                .await
        ),
        BOX_PROBE_SPEC_NOT_AN_OBJECT,
        "{CASE}: the shape refusal wins over a current token"
    );
    assert_eq!(
        refused(
            "a number under a spent token",
            store
                .set_box_probe_spec(Some(json!(1)), Some(row.updated_at - TimeDelta::seconds(1)))
                .await
        ),
        BOX_PROBE_SPEC_NOT_AN_OBJECT,
        "{CASE}: the shape refusal wins over a spent token"
    );
    assert_eq!(
        refused(
            "a clear with no token over a row",
            store.set_box_probe_spec(None, None).await
        ),
        BOX_PROBE_SPEC_CLEAR_NEEDS_A_TOKEN,
        "{CASE}: a clear with no token is refused even though a row exists"
    );
    assert_eq!(
        store.box_probe_spec().await.expect(CASE),
        Some(row),
        "{CASE}: no refusal over the row wrote anything, the token included"
    );
}
