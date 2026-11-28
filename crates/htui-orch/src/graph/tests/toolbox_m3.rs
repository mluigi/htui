//! The `toolbox_m3` module of `tests`.
#![cfg(test)]

use htui_core::fixtures::ids;
use htui_core::model::{
    Activation, BindingKey, BindingLevel, Command, CommandId, CommandPatch, EnvPreset, EnvPresetId,
    EnvPresetPatch, EnvValue, NewCommand, NewEnvPreset,
};
use htui_core::store::{MemStore, StoreError};

use super::super::{CasOutcome, GraphSnapshot, ResolveError, RunMode, WriteStore, topology_v2};
use super::{
    BTreeMap, FEATURE_TOPOLOGY, FEATURE_TOPOLOGY_V2, TOPOLOGY_MOVED, TestSource, attach_mcp,
    feat_1, resolve_feat,
};

/// A command called `name`, created through the store's writer.
async fn command(store: &MemStore, name: &str) -> Command {
    store
        .create_command(NewCommand {
            id: CommandId::new(),
            name: name.to_owned(),
            description: format!("the {name} command"),
            body: format!("Run the {name} routine."),
            created_by: ids::USER,
        })
        .await
        .expect("the command is legal")
}

/// A preset called `name` setting `entries`, created through the store's writer.
async fn preset_with(store: &MemStore, name: &str, entries: Vec<(String, EnvValue)>) -> EnvPreset {
    store
        .create_env_preset(NewEnvPreset {
            id: EnvPresetId::new(),
            name: name.to_owned(),
            description: format!("the {name} preset"),
            entries,
            created_by: ids::USER,
        })
        .await
        .expect("the preset is legal")
}

/// A preset called `name` setting one literal `REGION`.
async fn preset(store: &MemStore, name: &str) -> EnvPreset {
    preset_with(
        store,
        name,
        vec![("REGION".to_owned(), EnvValue::Literal(name.to_owned()))],
    )
    .await
}

/// The commands `node` picked, as `(name, level, active)`, through the snapshot's list.
fn commands_of(snapshot: &GraphSnapshot, node: &str) -> Vec<(String, BindingLevel, bool)> {
    let toolbox = snapshot.toolbox.as_ref();
    row(snapshot, node)
        .commands
        .iter()
        .map(|pick| {
            let command = &toolbox.expect("a pick needs a toolbox").commands[pick.index];
            (command.name.clone(), pick.level, pick.active)
        })
        .collect()
}

/// The presets `node` picked, as `(name, level, active)`, through the snapshot's list.
fn presets_of(snapshot: &GraphSnapshot, node: &str) -> Vec<(String, BindingLevel, bool)> {
    let toolbox = snapshot.toolbox.as_ref();
    row(snapshot, node)
        .env
        .iter()
        .map(|pick| {
            let preset = &toolbox.expect("a pick needs a toolbox").env_presets[pick.index];
            (preset.name.clone(), pick.level, pick.active)
        })
        .collect()
}

fn row<'a>(snapshot: &'a GraphSnapshot, node: &str) -> &'a htui_core::model::SnapshotPhase {
    snapshot
        .phases
        .iter()
        .find(|phase| phase.name == node)
        .unwrap_or_else(|| panic!("the snapshot has node `{node}`"))
}

async fn frozen(store: &MemStore) -> GraphSnapshot {
    resolve_feat(store, &TestSource::claude(store))
        .await
        .expect("the seeded feature graph resolves")
        .snapshot
}

/// D6, D8: every row resolves its own commands and presets; the most specific level wins
/// whole, an `off` winner stays in the row inactive; each list is deduped and ordered by
/// name bytes; no server is bound, so the server list is empty.
#[tokio::test]
async fn the_frozen_toolbox_holds_commands_and_presets_per_phase_row() {
    let store = MemStore::demo();
    let ship = command(&store, "ship").await;
    let lint = command(&store, "lint").await;
    let billing = preset(&store, "billing").await;
    let aws = preset(&store, "aws").await;
    attach_mcp(&store, BindingKey::global(ship.id), Activation::Always).await;
    attach_mcp(
        &store,
        BindingKey::project(ship.id, ids::PROJECT_HTUI),
        Activation::Off,
    )
    .await;
    attach_mcp(&store, BindingKey::global(lint.id), Activation::Always).await;
    attach_mcp(&store, BindingKey::global(aws.id), Activation::Always).await;
    attach_mcp(
        &store,
        BindingKey::project(billing.id, ids::PROJECT_HTUI),
        Activation::Always,
    )
    .await;

    let snapshot = frozen(&store).await;

    let toolbox = snapshot
        .toolbox
        .as_ref()
        .expect("commands and presets bound");
    assert!(toolbox.servers.is_empty(), "no server is bound");
    assert_eq!(
        toolbox
            .commands
            .iter()
            .map(|command| command.name.as_str())
            .collect::<Vec<_>>(),
        ["lint", "ship"],
        "each command once, ordered by name bytes"
    );
    assert_eq!(
        toolbox.commands[0],
        htui_core::model::SnapshotCommand::from(&lint)
    );
    assert_eq!(
        toolbox
            .env_presets
            .iter()
            .map(|preset| preset.name.as_str())
            .collect::<Vec<_>>(),
        ["aws", "billing"],
        "each preset once, ordered by name bytes"
    );
    assert_eq!(
        toolbox.env_presets[1],
        htui_core::model::SnapshotEnvPreset::from(&billing)
    );
    assert!(snapshot.phases.len() > 1, "the graph has several rows");
    for phase in &snapshot.phases {
        assert!(phase.mcp.is_empty(), "`{}` binds no server", phase.name);
        assert_eq!(
            commands_of(&snapshot, &phase.name),
            [
                ("lint".to_owned(), BindingLevel::Global, true),
                ("ship".to_owned(), BindingLevel::Project, false),
            ],
            "row `{}`",
            phase.name
        );
        assert_eq!(
            presets_of(&snapshot, &phase.name),
            [
                ("aws".to_owned(), BindingLevel::Global, true),
                ("billing".to_owned(), BindingLevel::Project, true),
            ],
            "row `{}`",
            phase.name
        );
    }
}

/// D8: a phase-level attachment of either kind reaches only its phase's row.
#[tokio::test]
async fn a_phase_attachment_reaches_only_its_phase() {
    let store = MemStore::demo();
    let ship = command(&store, "ship").await;
    let billing = preset(&store, "billing").await;
    attach_mcp(
        &store,
        BindingKey::phase(ship.id, ids::PROJECT_HTUI, ids::PHASE_HTUI_IMPLEMENT),
        Activation::Always,
    )
    .await;
    attach_mcp(
        &store,
        BindingKey::phase(billing.id, ids::PROJECT_HTUI, ids::PHASE_HTUI_IMPLEMENT),
        Activation::Always,
    )
    .await;

    let snapshot = frozen(&store).await;

    assert_eq!(
        commands_of(&snapshot, "implement"),
        [("ship".to_owned(), BindingLevel::Phase, true)]
    );
    assert_eq!(
        presets_of(&snapshot, "implement"),
        [("billing".to_owned(), BindingLevel::Phase, true)]
    );
    for phase in snapshot
        .phases
        .iter()
        .filter(|phase| phase.name != "implement")
    {
        assert!(
            phase.commands.is_empty(),
            "`{}` binds no command",
            phase.name
        );
        assert!(phase.env.is_empty(), "`{}` binds no preset", phase.name);
    }
}

/// D8: the freeze no longer stops at "no server": a toolbox of one preset is a toolbox.
#[tokio::test]
async fn a_toolbox_with_only_a_preset_is_frozen() {
    let store = MemStore::demo();
    let billing = preset(&store, "billing").await;
    attach_mcp(
        &store,
        BindingKey::project(billing.id, ids::PROJECT_HTUI),
        Activation::Always,
    )
    .await;

    let snapshot = frozen(&store).await;

    let toolbox = snapshot.toolbox.as_ref().expect("the preset is frozen");
    assert!(toolbox.servers.is_empty() && toolbox.commands.is_empty());
    assert_eq!(
        toolbox.env_presets,
        [htui_core::model::SnapshotEnvPreset::from(&billing)]
    );
    for phase in &snapshot.phases {
        assert_eq!(
            presets_of(&snapshot, &phase.name),
            [("billing".to_owned(), BindingLevel::Project, true)]
        );
    }
    let json = serde_json::to_value(&snapshot).expect("encodes");
    assert!(json["toolbox"].get("commands").is_none(), "{json}");
    let back: GraphSnapshot = serde_json::from_value(json).expect("decodes");
    assert_eq!(back, snapshot);
}

/// D8: the snapshot is the run's own copy: a command or preset edited or deleted after
/// the resolve does not reach it.
#[tokio::test]
async fn a_later_edit_does_not_change_a_started_runs_set() {
    let store = MemStore::demo();
    let ship = command(&store, "ship").await;
    let billing = preset(&store, "billing").await;
    for key in [
        BindingKey::project(ship.id, ids::PROJECT_HTUI),
        BindingKey::project(billing.id, ids::PROJECT_HTUI),
    ] {
        attach_mcp(&store, key, Activation::Always).await;
    }
    let started = frozen(&store).await;
    let bytes = serde_json::to_string(&started).expect("encodes");

    let outcome = store
        .update_command(
            ship.id,
            ship.updated_at,
            CommandPatch {
                body: Some("Edited.".to_owned()),
                ..CommandPatch::default()
            },
        )
        .await
        .expect("the edit is legal");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
    let outcome = store
        .update_env_preset(
            billing.id,
            billing.updated_at,
            EnvPresetPatch {
                entries: Some(vec![(
                    "REGION".to_owned(),
                    EnvValue::Literal("edited".to_owned()),
                )]),
                ..EnvPresetPatch::default()
            },
        )
        .await
        .expect("the edit is legal");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");

    let edited = frozen(&store).await;
    let toolbox = edited.toolbox.as_ref().expect("still bound");
    assert_eq!(
        toolbox.commands[0].body, "Edited.",
        "a run started now sees it"
    );
    assert_eq!(
        toolbox.env_presets[0].entries,
        [("REGION".to_owned(), EnvValue::Literal("edited".to_owned()))]
    );
    assert_eq!(
        serde_json::to_string(&started).expect("encodes"),
        bytes,
        "the started run's copy does not"
    );
    let kept = started.toolbox.as_ref().expect("bound");
    assert_eq!(kept.commands[0].body, "Run the ship routine.");
    assert_eq!(
        kept.env_presets[0].entries,
        [("REGION".to_owned(), EnvValue::Literal("billing".to_owned()))]
    );

    store.delete_command(ship.id).await.expect("there");
    store.delete_env_preset(billing.id).await.expect("there");
    let gone = frozen(&store).await;
    assert_eq!(gone.toolbox, None, "a run started now sees the deletes");
    assert_eq!(serde_json::to_string(&started).expect("encodes"), bytes);
}

/// D4, D8: the snapshot carries a preset's secret **name** in the `{"secret": name}` shape
/// the launch resolves by, never a value. The freeze is handed no secret provider, so the
/// sentinel, the value a provider would hold for that name, cannot reach it; the launch
/// side is pinned where the env plan reads the secrets.
#[tokio::test]
async fn the_snapshot_carries_secret_names_not_values() {
    const SENTINEL: &str = "sk-sentinel-value-0f3a";
    let store = MemStore::demo();
    let billing = preset_with(
        &store,
        "billing",
        vec![
            (
                "API_TOKEN".to_owned(),
                EnvValue::Secret("BILLING_TOKEN".to_owned()),
            ),
            ("REGION".to_owned(), EnvValue::Literal("eu-west".to_owned())),
        ],
    )
    .await;
    attach_mcp(
        &store,
        BindingKey::project(billing.id, ids::PROJECT_HTUI),
        Activation::Always,
    )
    .await;

    let snapshot = frozen(&store).await;

    let json = serde_json::to_string(&snapshot).expect("encodes");
    let debug = format!("{snapshot:?}");
    for text in [&json, &debug] {
        assert!(text.contains("BILLING_TOKEN"), "the secret's name is kept");
        assert!(!text.contains(SENTINEL), "no value is frozen");
    }
    assert!(
        json.contains(r#"["API_TOKEN",{"secret":"BILLING_TOKEN"}]"#),
        "{json}"
    );
}

/// D8: commands and presets are not hashed: `without_picks` clears a node's `commands`
/// and `env` (its fast path included), so both digests are the bare graph's.
#[tokio::test]
async fn topology_ignores_the_new_lists() {
    let store = MemStore::demo();
    let ship = command(&store, "ship").await;
    let billing = preset(&store, "billing").await;
    attach_mcp(&store, BindingKey::global(ship.id), Activation::Always).await;
    attach_mcp(&store, BindingKey::global(billing.id), Activation::Always).await;

    let snapshot = frozen(&store).await;

    assert!(snapshot.toolbox.is_some());
    assert!(
        snapshot.phases.iter().all(|phase| phase.mcp.is_empty()
            && !phase.commands.is_empty()
            && !phase.env.is_empty())
    );
    assert_eq!(snapshot.topology, FEATURE_TOPOLOGY_V2, "{TOPOLOGY_MOVED}");
    assert_eq!(
        topology_v2(&snapshot.phases, &snapshot.edges).expect("serialises"),
        snapshot.topology,
        "recomputed over phases that carry their picks"
    );
    assert_eq!(
        super::super::topology(&snapshot.phases).expect("serialises"),
        FEATURE_TOPOLOGY,
        "{TOPOLOGY_MOVED}"
    );

    // One kind alone still takes the slow path.
    for keep_commands in [true, false] {
        let mut phases = snapshot.phases.clone();
        for phase in &mut phases {
            if keep_commands {
                phase.env.clear();
            } else {
                phase.commands.clear();
            }
        }
        assert_eq!(
            super::super::topology(&phases).expect("serialises"),
            FEATURE_TOPOLOGY,
            "{TOPOLOGY_MOVED}"
        );
    }
}

/// D8: `resolve_or_refused`, what a resume calls, reads no command or preset and freezes
/// none; only `resolve` does.
#[tokio::test]
async fn resuming_a_run_does_not_refreeze() {
    let store = MemStore::demo();
    let ship = command(&store, "ship").await;
    let billing = preset(&store, "billing").await;
    attach_mcp(&store, BindingKey::global(ship.id), Activation::Always).await;
    attach_mcp(&store, BindingKey::global(billing.id), Activation::Always).await;
    let item = feat_1(&store).await;
    let source = TestSource::claude(&store);

    let resolution = super::super::resolve_or_refused(
        &store,
        &source,
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        ids::BOX,
    )
    .await
    .expect("the feature graph resolves");
    let super::super::Resolution::Resolved(live) = resolution else {
        panic!("the seeded feature graph is not refused");
    };
    assert_eq!(live.snapshot.toolbox, None, "resume's read freezes nothing");
    assert!(
        live.snapshot
            .phases
            .iter()
            .all(|phase| phase.commands.is_empty() && phase.env.is_empty())
    );
    assert_eq!(
        source
            .toolbox_reads
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "and reads no command or preset"
    );

    let started = resolve_feat(&store, &source)
        .await
        .expect("resolves")
        .snapshot;
    assert!(started.toolbox.is_some(), "resolve does");
    assert!(
        source
            .toolbox_reads
            .load(std::sync::atomic::Ordering::SeqCst)
            > 0
    );
}

/// D8: a failed read of either set refuses the run start; it is no silently empty set.
#[tokio::test]
async fn a_failed_command_or_preset_read_refuses_the_run_start() {
    let store = MemStore::demo();
    for (commands, presets, sentence) in [
        (true, false, "the commands could not be read"),
        (false, true, "the presets could not be read"),
    ] {
        let source = TestSource {
            command_fails: commands,
            env_fails: presets,
            ..TestSource::claude(&store)
        };
        let error = resolve_feat(&store, &source)
            .await
            .expect_err("the set cannot be read");
        assert_eq!(
            error,
            ResolveError::Store(StoreError::Constraint(sentence.to_owned()))
        );
    }
}
