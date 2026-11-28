//! Tests of `skills`.
#![cfg(test)]

use super::{
    BUNDLE_REQUEST_NAMES, COMMAND_REQUEST_NAMES, CommandDraft, CommandWrite,
    ENV_PRESET_REQUEST_NAMES, EnvPresetDraft, EnvPresetWrite, MCP_REQUEST_NAMES, McpServerDraft,
    McpServerWrite, READ_NAME, REQUEST_NAMES, SkillWrite, SkillsSnapshot, StaleWhat,
    bundle_switched, coding_of, serve, written,
};
use crate::store_worker::{self, StoreReply, StoreRequest};
use crate::templates::TemplateBody;
use chrono::{DateTime, Duration, Utc};
use htui_core::fixtures::{self, ids};
use htui_core::model::bundle::bundled;
use htui_core::model::{
    Activation, Attachment, BindingChange, BindingKey, BindingKind, CommandId, CommandPatch,
    EnvPresetId, EnvPresetPatch, EnvValue, McpServerId, McpServerPatch, McpTransport, NewRepo,
    PhaseId, RepoBoxPath, RepoId, Scope, SkillId, SkillPatch, StepGraph, StepGraphId,
};
use htui_core::model::{BundleSwitch, ProjectId, ProjectType};
use htui_core::store::{
    BundleStore as _, MemStore, StoreError, WriteStore as _, bundle_part_not_switchable,
};
use htui_store::{Backend, CacheStore, DATABASE_UNREACHABLE, PROMPT_ON_SERVER_ONLY};

fn demo() -> Backend {
    Backend::memory(MemStore::demo())
}

/// The Platform workspace's scope: `htui` then `agy`, by `workspace_project.position`.
async fn platform_scope(backend: &Backend) -> Scope {
    let StoreReply::Workspaces(workspaces) =
        store_worker::serve(backend, &StoreRequest::Workspaces).await
    else {
        panic!("workspaces answered with the wrong variant")
    };
    let platform = workspaces
        .iter()
        .find(|w| w.slug == "platform")
        .expect("the demo fixture holds the `platform` workspace");
    Scope::from_workspace(platform)
}

async fn read(backend: &Backend, scope: &Scope) -> SkillsSnapshot {
    match serve(backend, &StoreRequest::Skills(scope.clone())).await {
        Ok(StoreReply::Skills(snapshot)) => *snapshot,
        other => panic!("the read answered {other:?}"),
    }
}

/// The snapshot and outcome of a `SkillWritten` reply whose re-read succeeded, or a panic
/// naming what came back instead (MOD-59 D1).
async fn applied(backend: &Backend, request: &StoreRequest) -> (SkillsSnapshot, SkillWrite) {
    match serve(backend, request).await {
        Ok(StoreReply::SkillWritten {
            snapshot: Ok(snapshot),
            outcome,
        }) => (*snapshot, outcome),
        other => panic!("{} answered {other:?}", request.name()),
    }
}

/// The snapshot and `what` of a `SkillsStale` reply, or a panic naming what came back.
async fn stale(backend: &Backend, request: &StoreRequest) -> (SkillsSnapshot, StaleWhat) {
    match serve(backend, request).await {
        Ok(StoreReply::SkillsStale { snapshot, what }) => (*snapshot, what),
        other => panic!("{} answered {other:?}", request.name()),
    }
}

fn always() -> Attachment {
    Attachment {
        pinned_version: None,
        position: 0,
        activation: Activation::Always,
        globs: Vec::new(),
        languages: Vec::new(),
    }
}

fn import(scope: &Scope, path: &str) -> StoreRequest {
    StoreRequest::ImportSkills {
        scope: scope.clone(),
        paths: vec![path.to_owned()],
    }
}

fn create(scope: &Scope, name: &str, body: &str) -> StoreRequest {
    StoreRequest::CreateSkill {
        scope: scope.clone(),
        name: name.to_owned(),
        description: format!("{name}, briefly"),
        body: TemplateBody::new(body),
    }
}

fn edit(scope: &Scope, skill: SkillId, expected: DateTime<Utc>, description: &str) -> StoreRequest {
    StoreRequest::EditSkill {
        scope: scope.clone(),
        skill,
        expected,
        patch: SkillPatch {
            name: None,
            description: Some(description.to_owned()),
        },
    }
}

fn save(scope: &Scope, skill: SkillId, expected: i32, body: &str) -> StoreRequest {
    StoreRequest::SaveSkillVersion {
        scope: scope.clone(),
        skill,
        expected,
        body: TemplateBody::new(body),
    }
}

fn bind(
    scope: &Scope,
    key: BindingKey,
    expected: Option<DateTime<Utc>>,
    change: BindingChange,
) -> StoreRequest {
    StoreRequest::SetSkillBinding {
        scope: scope.clone(),
        key,
        expected,
        change,
    }
}

/// The demo's phase-level attachment: `rust-style` on `htui`'s `implement` phase.
fn demo_phase_key() -> BindingKey {
    BindingKey::phase(
        ids::SKILL_RUST_STYLE,
        ids::PROJECT_HTUI,
        ids::PHASE_HTUI_IMPLEMENT,
    )
}

/// F-K: the demo with one override graph on `htui` and repo `core`, so the snapshot has an
/// override to leave out and a repo name to carry.
#[tokio::test]
async fn the_snapshot_carries_the_library_the_attachments_and_the_scope_s_graphs() {
    let mut data = fixtures::demo_data();
    data.graphs.push(StepGraph {
        id: StepGraphId::new(),
        scope: htui_core::model::GraphScope::Project(ids::PROJECT_HTUI),
        name: "FEAT-1-override".to_owned(),
        description: String::new(),
        is_override: true,
        revision: 0,
        target_id: None,
        created_at: DateTime::UNIX_EPOCH,
        updated_at: DateTime::UNIX_EPOCH,
    });
    let store = MemStore::from_demo(data);
    store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "core".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the demo takes a repo on `htui`");
    let backend = Backend::memory(store);
    let scope = platform_scope(&backend).await;
    assert_eq!(scope.project_ids, vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);

    let snapshot = read(&backend, &scope).await;

    let library: Vec<(&str, Vec<i32>)> = snapshot
        .skills
        .iter()
        .map(|entry| {
            (
                entry.skill.name.as_str(),
                entry.versions.iter().map(|row| row.version).collect(),
            )
        })
        .collect();
    assert_eq!(
        library,
        vec![("rust-style", vec![1, 2]), ("tests", vec![1])],
        "the library in name order, each with every version ascending"
    );
    assert!(
        snapshot.global.is_empty(),
        "the demo attaches nothing globally"
    );
    assert_eq!(
        snapshot
            .projects
            .iter()
            .map(|p| p.project)
            .collect::<Vec<_>>(),
        scope.project_ids,
        "one entry per scope project, in scope order"
    );

    let htui = snapshot
        .project(ids::PROJECT_HTUI)
        .expect("htui is in the scope");
    assert_eq!(
        htui.bindings.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![
            ids::BINDING_HTUI_RUST_STYLE,
            ids::BINDING_HTUI_IMPLEMENT_RUST_STYLE,
            ids::BINDING_HTUI_TESTS,
        ],
        "the three demo rows, (skill_id, phase_id) order with the project row first (D91)"
    );
    let graphs: Vec<&str> = htui
        .graphs
        .iter()
        .map(|(graph, _)| graph.name.as_str())
        .collect();
    assert_eq!(
        graphs,
        ["analysis", "bug", "feature", "refactor", "tooling"],
        "name order, the override graph left out"
    );
    assert_eq!(
        htui.graphs
            .iter()
            .map(|(_, phases)| phases.len())
            .sum::<usize>(),
        15
    );
    for (graph, phases) in &htui.graphs {
        assert!(phases.iter().all(|phase| phase.graph_id == graph.id));
        assert!(
            phases.windows(2).all(|w| w[0].position < w[1].position),
            "{}'s phases by position",
            graph.name
        );
    }
    assert_eq!(htui.repos, ["core"]);

    let agy = snapshot
        .project(ids::PROJECT_AGY)
        .expect("agy is in the scope");
    assert!(agy.bindings.is_empty());
    assert!(agy.repos.is_empty());

    let rust_style = snapshot
        .by_name("rust-style")
        .expect("the demo holds rust-style");
    assert_eq!(rust_style.skill.id, ids::SKILL_RUST_STYLE);
    assert_eq!(snapshot.entry(ids::SKILL_RUST_STYLE), Some(rust_style));
    assert_eq!(
        snapshot.head(ids::SKILL_RUST_STYLE).map(|row| row.version),
        Some(2)
    );
    assert_eq!(
        snapshot
            .version(ids::SKILL_RUST_STYLE, 1)
            .map(|row| row.version),
        Some(1)
    );
    assert_eq!(snapshot.head(SkillId::new()), None);
    assert_eq!(
        snapshot.binding(demo_phase_key()).map(|row| row.id),
        Some(ids::BINDING_HTUI_IMPLEMENT_RUST_STYLE)
    );
    assert_eq!(
        snapshot.binding(BindingKey {
            project: None,
            phase: None,
            ..demo_phase_key()
        }),
        None,
        "no global row"
    );
    assert_eq!(snapshot.project(ids::PROJECT_VULKAN), None);
}

/// MOD-127 M1 T4: the snapshot holds the scope workspace's attachments and each project's
/// item kinds, and `binding` finds a row at either level by its full key; a workspace
/// attachment through the request answers `SkillWritten`, one onto a vanished workspace or
/// item kind `SkillsStale`.
#[tokio::test]
async fn the_snapshot_carries_workspace_rows_and_item_kinds() {
    let store = MemStore::demo();
    let kinds = store
        .item_kinds(ids::PROJECT_HTUI)
        .await
        .expect("htui's kinds");
    let kind = kinds.first().expect("the demo gives htui a kind").clone();
    let backend = Backend::memory(store);
    let scope = platform_scope(&backend).await;

    let before = read(&backend, &scope).await;
    assert_eq!(
        before.workspaces.len(),
        1,
        "one entry, the scope's workspace"
    );
    assert_eq!(before.workspaces[0].workspace, scope.workspace_id);
    assert_eq!(before.workspaces[0].name, "Platform");
    assert!(before.workspaces[0].bindings.is_empty());
    let htui = before.project(ids::PROJECT_HTUI).expect("htui");
    assert_eq!(
        htui.item_kinds.iter().map(|k| k.id).collect::<Vec<_>>(),
        kinds.iter().map(|k| k.id).collect::<Vec<_>>(),
        "the project's kinds, the store's order"
    );

    let ws_key = BindingKey::workspace(ids::SKILL_TESTS, scope.workspace_id);
    let (after, wrote) = applied(
        &backend,
        &bind(&scope, ws_key, None, BindingChange::Attach(always())),
    )
    .await;
    assert!(matches!(wrote, SkillWrite::Attached { key, .. } if key == ws_key));
    assert_eq!(
        after.binding(ws_key).map(|row| row.workspace_id),
        Some(Some(scope.workspace_id)),
        "a workspace row is found by its key, in the workspace's entry"
    );
    assert!(after.global.is_empty(), "and is not a global row");

    let kind_key = BindingKey::item_kind(ids::SKILL_TESTS, ids::PROJECT_HTUI, kind.id);
    let (after, _) = applied(
        &backend,
        &bind(&scope, kind_key, None, BindingChange::Attach(always())),
    )
    .await;
    assert_eq!(
        after.binding(kind_key).map(|row| row.item_kind_id),
        Some(Some(kind.id)),
        "an item-kind row is found in its project's rows"
    );
    assert_eq!(
        after
            .binding(BindingKey::project(ids::SKILL_TESTS, ids::PROJECT_HTUI))
            .map(|row| (row.id, row.item_kind_id)),
        Some((ids::BINDING_HTUI_TESTS, None)),
        "the demo's project row is another key, untouched"
    );

    let gone = BindingKey::workspace(ids::SKILL_TESTS, htui_core::model::WorkspaceId::new());
    let (_, what) = stale(
        &backend,
        &bind(&scope, gone, None, BindingChange::Attach(always())),
    )
    .await;
    assert_eq!(what, StaleWhat::Binding(gone), "a vanished workspace");
    let gone = BindingKey::item_kind(
        ids::SKILL_TESTS,
        ids::PROJECT_HTUI,
        htui_core::model::ItemKindId::new(),
    );
    let (_, what) = stale(
        &backend,
        &bind(&scope, gone, None, BindingChange::Attach(always())),
    )
    .await;
    assert_eq!(what, StaleWhat::Binding(gone), "a vanished item kind");
}

/// MOD-9 D126: the snapshot names the repos this box has no checkout path for, so the
/// attachments pane can warn on a `glob` row that could never fire here.
#[tokio::test]
async fn the_snapshot_lists_repos_with_no_path_on_this_box() {
    let store = MemStore::demo();
    let rooted = RepoId::new();
    for (id, name, is_primary) in [(rooted, "htui", true), (RepoId::new(), "web", false)] {
        store
            .create_repo(NewRepo {
                id,
                project_id: ids::PROJECT_HTUI,
                name: name.to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
                is_primary,
                vcs: htui_core::model::Vcs::Git,
            })
            .await
            .expect("the demo takes a repo on `htui`");
    }
    store
        .upsert_repo_box_path(&RepoBoxPath {
            repo_id: rooted,
            box_id: ids::BOX,
            local_path: "/src/htui".to_owned(),
            updated_at: DateTime::UNIX_EPOCH,
        })
        .await
        .expect("the path write");
    let backend = Backend::memory(store);
    let scope = platform_scope(&backend).await;

    let snapshot = read(&backend, &scope).await;

    let htui = snapshot
        .project(ids::PROJECT_HTUI)
        .expect("htui is in the scope");
    assert_eq!(htui.repos, ["htui", "web"]);
    assert_eq!(htui.unrooted, ["web"], "only `web` has no path on this box");
    let agy = snapshot
        .project(ids::PROJECT_AGY)
        .expect("agy is in the scope");
    assert!(agy.unrooted.is_empty(), "agy has no repo to be unrooted");
}

/// MOD-59 D1, D2: every write that applied answers `SkillWritten`, naming what the store
/// stored, beside the snapshot re-read after it.
#[tokio::test]
async fn each_write_answers_skill_written_with_what_the_store_stored() {
    let backend = demo();
    let scope = platform_scope(&backend).await;

    let (created, outcome) = applied(
        &backend,
        &create(&scope, "docs-style", "Write the doc first.\n"),
    )
    .await;
    let entry = created
        .by_name("docs-style")
        .expect("the created skill is in the fresh snapshot")
        .clone();
    assert_eq!(
        outcome,
        SkillWrite::Created {
            skill: entry.skill.id,
            name: "docs-style".to_owned(),
        },
        "the id the worker minted"
    );
    assert_eq!(
        entry
            .versions
            .iter()
            .map(|row| (row.version, row.body.as_str()))
            .collect::<Vec<_>>(),
        [(1, "Write the doc first.\n")]
    );
    assert_eq!(
        entry.skill.created_by,
        ids::USER,
        "the worker fills `created_by`"
    );
    assert_eq!(entry.versions[0].created_by, ids::USER);
    assert_eq!(entry.versions[0].source, serde_json::json!({}));
    let id = entry.skill.id;

    let (edited, outcome) = applied(
        &backend,
        &edit(&scope, id, entry.skill.updated_at, "Docs, then code."),
    )
    .await;
    assert_eq!(
        edited.entry(id).map(|e| e.skill.description.as_str()),
        Some("Docs, then code.")
    );
    assert_eq!(
        outcome,
        SkillWrite::Edited {
            skill: id,
            name: "docs-style".to_owned(),
        }
    );

    let (saved, outcome) = applied(
        &backend,
        &save(&scope, id, 1, "Write the doc first, always.\n"),
    )
    .await;
    let head = saved.head(id).expect("the skill has a head");
    assert_eq!(head.version, 2);
    assert_eq!(head.body, "Write the doc first, always.\n");
    assert_eq!(head.created_by, ids::USER);
    assert_eq!(
        outcome,
        SkillWrite::Versioned {
            skill: id,
            version: 2,
        }
    );

    let key = BindingKey::global(id);
    let (attached, outcome) = applied(
        &backend,
        &bind(&scope, key, None, BindingChange::Attach(always())),
    )
    .await;
    let row = attached
        .binding(key)
        .expect("the global attachment is in the fresh snapshot")
        .clone();
    assert_eq!(attached.global, std::slice::from_ref(&row));
    assert_eq!(
        outcome,
        SkillWrite::Attached {
            key,
            updated_at: row.updated_at,
        },
        "the landed row's token (MOD-59 DV-1)"
    );

    let (detached, outcome) = applied(
        &backend,
        &bind(&scope, key, Some(row.updated_at), BindingChange::Detach),
    )
    .await;
    assert!(detached.global.is_empty(), "the detach re-reads without it");
    assert_eq!(outcome, SkillWrite::Detached { key });
}

#[tokio::test]
async fn a_spent_token_answers_skills_stale_with_what_went_stale() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let before = read(&backend, &scope).await;
    let rust_style = before
        .entry(ids::SKILL_RUST_STYLE)
        .expect("the demo holds rust-style")
        .skill
        .clone();

    let (fresh, what) = stale(
        &backend,
        &edit(
            &scope,
            rust_style.id,
            rust_style.updated_at - Duration::seconds(1),
            "never stored",
        ),
    )
    .await;
    assert_eq!(what, StaleWhat::Skill(rust_style.id));
    assert_eq!(fresh, before, "a stale edit writes nothing");

    let (fresh, what) = stale(&backend, &save(&scope, rust_style.id, 1, "never stored\n")).await;
    assert_eq!(what, StaleWhat::Version(rust_style.id), "the head is 2");
    assert_eq!(fresh, before);

    let key = demo_phase_key();
    let (fresh, what) = stale(
        &backend,
        &bind(&scope, key, None, BindingChange::Attach(always())),
    )
    .await;
    assert_eq!(
        what,
        StaleWhat::Binding(key),
        "a row already sits at the key"
    );
    assert_eq!(fresh, before);

    let gone = SkillId::new();
    let (fresh, what) = stale(&backend, &edit(&scope, gone, rust_style.updated_at, "x")).await;
    assert_eq!(
        what,
        StaleWhat::Skill(gone),
        "a skill gone is a miss like a spent token"
    );
    assert_eq!(fresh, before);

    let (fresh, what) = stale(&backend, &save(&scope, gone, 0, "never stored\n")).await;
    assert_eq!(what, StaleWhat::Version(gone));
    assert_eq!(fresh, before);

    let no_phase = BindingKey {
        phase: Some(PhaseId::new()),
        ..key
    };
    let (fresh, what) = stale(
        &backend,
        &bind(&scope, no_phase, None, BindingChange::Attach(always())),
    )
    .await;
    assert_eq!(what, StaleWhat::Binding(no_phase), "a phase gone is a miss");
    assert_eq!(fresh, before);
}

/// MOD-59 D5: a re-read that fails after a write applied still answers the write's own
/// variant, the failure rendered as `Failed` would render it. `MemStore` cannot fail a read
/// inside one `serve`, so the mapping is pinned here.
#[test]
fn a_reread_that_fails_after_an_applied_write_still_names_the_write() {
    let outcome = SkillWrite::Versioned {
        skill: ids::SKILL_TESTS,
        version: 2,
    };
    let reply = written(
        Err(StoreError::Unreachable("gone".to_owned())),
        outcome.clone(),
    );
    match reply {
        StoreReply::SkillWritten {
            snapshot: Err(message),
            outcome: named,
        } => {
            assert_eq!(message, "store unreachable: gone");
            assert_eq!(named, outcome);
        }
        other => panic!("a landed write answers `SkillWritten`, not {other:?}"),
    }
}

#[tokio::test]
async fn a_refused_write_answers_failed_with_the_store_sentence() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let before = read(&backend, &scope).await;

    let reply = store_worker::serve(&backend, &create(&scope, "Bad", "A body.\n")).await;

    let StoreReply::Failed { request, message } = reply else {
        panic!("a refused name answers `Failed`, got {reply:?}")
    };
    assert_eq!(request, "create_skill");
    assert!(
        message.contains("skill.name"),
        "the store's sentence reaches the view: {message}"
    );
    assert_eq!(read(&backend, &scope).await, before, "nothing is written");
}

async fn offline() -> (tempfile::TempDir, Backend) {
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "skills-offline", 1)
        .await
        .expect("open a throwaway mirror");
    (root, Backend::Offline { cache, since: None })
}

fn htui_scope() -> Scope {
    Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI],
    }
}

/// Skills are not mirrored, so offline there is nothing to read: the Templates read's
/// sentence, and `Failed` for `skills` through the worker.
#[tokio::test]
async fn an_offline_read_is_refused_with_the_server_only_sentence() {
    let (_root, backend) = offline().await;
    let request = StoreRequest::Skills(htui_scope());

    assert_eq!(
        serve(&backend, &request).await.err(),
        Some(StoreError::Unreachable(PROMPT_ON_SERVER_ONLY.to_owned()))
    );
    match store_worker::serve(&backend, &request).await {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, READ_NAME);
            assert!(message.contains(PROMPT_ON_SERVER_ONLY), "{message}");
        }
        other => panic!("an offline read is refused, not {other:?}"),
    }
}

/// Offline there is no writer, so each of the four writes and the import is refused before
/// anything is sent, with the unreachable-database sentence, under its own name.
#[tokio::test]
async fn an_offline_write_is_refused_with_the_unreachable_sentence() {
    let (_root, backend) = offline().await;
    let scope = htui_scope();
    let writes = [
        create(&scope, "docs-style", "A body.\n"),
        edit(&scope, ids::SKILL_RUST_STYLE, DateTime::UNIX_EPOCH, "x"),
        save(&scope, ids::SKILL_RUST_STYLE, 2, "A body.\n"),
        bind(
            &scope,
            demo_phase_key(),
            Some(DateTime::UNIX_EPOCH),
            BindingChange::Detach,
        ),
        import(&scope, "/nowhere"),
    ];
    assert_eq!(writes.len(), REQUEST_NAMES.len() - 1, "every write is here");

    for (write, name) in writes.iter().zip(&REQUEST_NAMES[1..]) {
        assert_eq!(
            serve(&backend, write).await.err(),
            Some(StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned())),
            "{name}"
        );
        match store_worker::serve(&backend, write).await {
            StoreReply::Failed { request, message } if *name != REQUEST_NAMES[4] => {
                assert_eq!(request, *name);
                assert!(message.contains(DATABASE_UNREACHABLE), "{message}");
            }
            // MOD-127 M3 R2 (L3): an attach is refused by its key's kind.
            StoreReply::BindingFailed { kind, message } if *name == REQUEST_NAMES[4] => {
                assert_eq!(kind, BindingKind::Skill);
                assert!(message.contains(DATABASE_UNREACHABLE), "{message}");
            }
            other => panic!("an offline {name} is refused, not {other:?}"),
        }
    }
}

/// MOD-127 M3 R2 (L3): a refused attach names its key's kind, so the view of that kind alone
/// takes it, whichever toolbox kind the key attaches.
#[tokio::test]
async fn a_refused_attach_names_its_kind() {
    let (_root, backend) = offline().await;
    let scope = htui_scope();
    let keys = [
        BindingKey::global(McpServerId::new()),
        BindingKey::global(CommandId::new()),
        BindingKey::global(EnvPresetId::new()),
        demo_phase_key(),
    ];
    for key in keys {
        let reply =
            store_worker::serve(&backend, &bind(&scope, key, None, BindingChange::Detach)).await;
        let StoreReply::BindingFailed { kind, message } = reply else {
            panic!("a refused attach answers `BindingFailed`, got {reply:?}")
        };
        assert_eq!(kind, key.target.kind());
        assert!(message.contains(DATABASE_UNREACHABLE), "{message}");
    }
}

#[test]
fn request_names_match_the_name_arms() {
    let scope = htui_scope();
    assert_eq!(READ_NAME, REQUEST_NAMES[0]);
    let samples = [
        StoreRequest::Skills(scope.clone()),
        create(&scope, "docs-style", ""),
        edit(&scope, ids::SKILL_TESTS, DateTime::UNIX_EPOCH, ""),
        save(&scope, ids::SKILL_TESTS, 1, ""),
        bind(&scope, demo_phase_key(), None, BindingChange::Detach),
        import(&scope, ""),
    ];
    let names: Vec<&str> = samples.iter().map(StoreRequest::name).collect();
    assert_eq!(names, REQUEST_NAMES);

    // MOD-59 D4: each outcome names the write it answers, the name the view's `busy` holds.
    let key = demo_phase_key();
    let outcomes = [
        (
            SkillWrite::Created {
                skill: ids::SKILL_TESTS,
                name: "docs-style".to_owned(),
            },
            &samples[1],
        ),
        (
            SkillWrite::Edited {
                skill: ids::SKILL_TESTS,
                name: "tests".to_owned(),
            },
            &samples[2],
        ),
        (
            SkillWrite::Versioned {
                skill: ids::SKILL_TESTS,
                version: 2,
            },
            &samples[3],
        ),
        (
            SkillWrite::Attached {
                key,
                updated_at: DateTime::UNIX_EPOCH,
            },
            &samples[4],
        ),
        (SkillWrite::Detached { key }, &samples[4]),
    ];
    for (outcome, request) in &outcomes {
        assert_eq!(outcome.request_name(), request.name(), "{outcome:?}");
    }
}

/// `StoreRequest` derives `Debug`; a skill body is user text, so a create and a save print
/// its length only (`TemplateBody`'s rule).
#[test]
fn a_skill_body_request_debug_prints_its_length_not_its_text() {
    let scope = htui_scope();
    for request in [
        save(&scope, ids::SKILL_TESTS, 1, "secret rule"),
        create(&scope, "docs-style", "secret rule"),
    ] {
        let shown = format!("{request:?}");
        assert!(!shown.contains("secret"), "{shown}");
        assert!(shown.contains("len: 11"), "{shown}");
    }
}

/// `try_serve` routes the import here, and the reply is the report beside a fresh snapshot of
/// the request's own scope, so the view can tell a crossed scope change as it does for
/// `Skills`.
#[tokio::test]
async fn an_import_is_routed_here_and_answers_its_report_beside_a_snapshot() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let dir = tempfile::tempdir().expect("a temp dir");
    let nested = dir.path().join("docs-style");
    std::fs::create_dir_all(&nested).expect("mkdir");
    std::fs::write(
        nested.join("SKILL.md"),
        "---\nname: docs-style\ndescription: Docs.\n---\n# Docs\n",
    )
    .expect("write");

    let reply =
        store_worker::serve(&backend, &import(&scope, &dir.path().display().to_string())).await;

    let StoreReply::SkillImports(imports) = reply else {
        panic!("`import_skills` answers `SkillImports`, not {reply:?}")
    };
    assert!(
        matches!(
            &imports.report[..],
            [crate::skill_import::ImportOutcome::Imported { name, version: 1, .. }]
                if name == "docs-style"
        ),
        "{:?}",
        imports.report
    );
    assert!(
        imports.snapshot.by_name("docs-style").is_some(),
        "the snapshot is read after the writes"
    );
    assert_eq!(
        imports
            .snapshot
            .projects
            .iter()
            .map(|entry| entry.project)
            .collect::<Vec<_>>(),
        scope.project_ids,
        "and of the request's scope"
    );
}

fn mcp_draft(name: &str) -> McpServerDraft {
    McpServerDraft {
        name: name.to_owned(),
        description: format!("{name}, briefly"),
        transport: McpTransport::Stdio,
        command: "mcp-docs".to_owned(),
        args: vec!["--stdio".to_owned()],
        url: None,
        headers: Vec::new(),
        env: vec![("DOCS_TOKEN".to_owned(), EnvValue::Secret("docs".to_owned()))],
        allow: vec!["search".to_owned()],
        deny: Vec::new(),
    }
}

fn create_mcp(scope: &Scope, name: &str) -> StoreRequest {
    StoreRequest::CreateMcpServer {
        scope: scope.clone(),
        draft: Box::new(mcp_draft(name)),
    }
}

fn edit_mcp(
    scope: &Scope,
    id: McpServerId,
    expected: DateTime<Utc>,
    description: &str,
) -> StoreRequest {
    StoreRequest::EditMcpServer {
        scope: scope.clone(),
        id,
        expected,
        patch: Box::new(McpServerPatch {
            description: Some(description.to_owned()),
            ..McpServerPatch::default()
        }),
    }
}

fn delete_mcp(scope: &Scope, id: McpServerId) -> StoreRequest {
    StoreRequest::DeleteMcpServer {
        scope: scope.clone(),
        id,
    }
}

/// The snapshot and outcome of a `McpServerWritten` reply whose re-read succeeded.
async fn applied_mcp(
    backend: &Backend,
    request: &StoreRequest,
) -> (SkillsSnapshot, McpServerWrite) {
    match serve(backend, request).await {
        Ok(StoreReply::McpServerWritten {
            snapshot: Ok(snapshot),
            outcome,
        }) => (*snapshot, outcome),
        other => panic!("{} answered {other:?}", request.name()),
    }
}

#[tokio::test]
async fn create_edit_delete_an_mcp_server() {
    let backend = demo();
    let scope = platform_scope(&backend).await;

    let (snapshot, outcome) = applied_mcp(&backend, &create_mcp(&scope, "docs")).await;
    let McpServerWrite::Created { server, name } = outcome else {
        panic!("a create answers `Created`, not {outcome:?}")
    };
    assert_eq!(name, "docs");
    let row = snapshot.mcp_server(server).expect("the re-read holds it");
    assert_eq!(row.command, "mcp-docs");
    assert_eq!(
        row.created_by,
        backend.this_user().await.expect("this user"),
        "the worker fills `created_by`"
    );
    assert_eq!(snapshot.mcp_by_name("docs").map(|row| row.id), Some(server));

    let token = row.updated_at;
    let (snapshot, outcome) =
        applied_mcp(&backend, &edit_mcp(&scope, server, token, "Docs lookup")).await;
    assert_eq!(
        outcome,
        McpServerWrite::Edited {
            server,
            name: "docs".to_owned()
        }
    );
    let row = snapshot.mcp_server(server).expect("still there");
    assert_eq!(row.description, "Docs lookup");
    assert!(row.updated_at > token, "the store stamped the edit");

    let (snapshot, outcome) = applied_mcp(&backend, &delete_mcp(&scope, server)).await;
    assert_eq!(
        outcome,
        McpServerWrite::Deleted {
            server,
            bindings: 0
        }
    );
    assert_eq!(
        server_names(&snapshot),
        SEEDED_SERVERS,
        "only the seeded tools servers are left"
    );
}

/// MOD-128 M1 T5: the demo is seeded with the tools catalogue, so it holds one owned
/// `mcp_server` per entry, in name byte order.
const SEEDED_SERVERS: [&str; 4] = ["gortex", "graphify", "headroom", "serena"];

fn server_names(snapshot: &SkillsSnapshot) -> Vec<&str> {
    snapshot
        .mcp_servers
        .iter()
        .map(|row| row.name.as_str())
        .collect()
}

/// A refusal that is no lost token (a bad name, a taken name) stays an error: `Failed`.
#[tokio::test]
async fn an_mcp_refusal_is_an_error_not_a_stale() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    applied_mcp(&backend, &create_mcp(&scope, "docs")).await;

    for bad in ["docs", "Docs", "htui"] {
        let err = serve(&backend, &create_mcp(&scope, bad))
            .await
            .expect_err("refused");
        assert!(matches!(err, StoreError::Constraint(_)), "{bad}: {err:?}");
    }
}

#[tokio::test]
async fn a_stale_edit_answers_stale() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let (snapshot, outcome) = applied_mcp(&backend, &create_mcp(&scope, "docs")).await;
    let McpServerWrite::Created { server, .. } = outcome else {
        panic!("{outcome:?}")
    };
    let token = snapshot.mcp_server(server).expect("created").updated_at;
    applied_mcp(&backend, &edit_mcp(&scope, server, token, "first")).await;

    // The spent token: stale, the snapshot is the fresh one, the other writer's text stands.
    let (snapshot, what) = stale(&backend, &edit_mcp(&scope, server, token, "second")).await;
    assert_eq!(what, StaleWhat::McpServer(server));
    assert_eq!(
        snapshot.mcp_server(server).expect("kept").description,
        "first"
    );

    // A server that is gone: edit and delete both answer stale for it.
    let gone = McpServerId::new();
    for request in [edit_mcp(&scope, gone, token, "x"), delete_mcp(&scope, gone)] {
        let (_, what) = stale(&backend, &request).await;
        assert_eq!(what, StaleWhat::McpServer(gone), "{}", request.name());
    }
}

#[tokio::test]
async fn the_snapshot_lists_servers_and_their_bindings() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let seeded = read(&backend, &scope).await;
    assert_eq!(
        server_names(&seeded),
        SEEDED_SERVERS,
        "the demo holds only the seeded tools servers"
    );
    for row in &seeded.mcp_servers {
        assert_eq!(
            seeded.bundle_owner(row.id),
            Some((row.name.as_str(), "mcp")),
            "each is its entry's `mcp` part"
        );
    }
    let (_, outcome) = applied_mcp(&backend, &create_mcp(&scope, "docs")).await;
    let McpServerWrite::Created { server, .. } = outcome else {
        panic!("{outcome:?}")
    };
    applied_mcp(&backend, &create_mcp(&scope, "build")).await;

    let key = BindingKey::global(server);
    let (snapshot, _) = applied(
        &backend,
        &bind(&scope, key, None, BindingChange::Attach(always())),
    )
    .await;

    assert_eq!(
        server_names(&snapshot),
        ["build", "docs", "gortex", "graphify", "headroom", "serena"],
        "name byte order"
    );
    let row = snapshot.binding(key).expect("the global binding is listed");
    assert_eq!(row.activation, Activation::Always);
    assert!(
        snapshot.mcp_server_of(row).is_some_and(|s| s.id == server),
        "the row says which server it attaches"
    );
    assert!(
        snapshot
            .binding(BindingKey::global(ids::SKILL_TESTS))
            .is_none(),
        "a skill key does not find the server's row"
    );
    assert_eq!(snapshot.global.len(), 1);

    // Deleting the server takes its bindings with it, and says how many.
    let (snapshot, outcome) = applied_mcp(&backend, &delete_mcp(&scope, server)).await;
    assert_eq!(
        outcome,
        McpServerWrite::Deleted {
            server,
            bindings: 1
        }
    );
    assert!(snapshot.global.is_empty());
}

#[tokio::test]
async fn offline_mcp_writes_are_refused() {
    let (_dir, backend) = offline().await;
    let scope = htui_scope();
    let id = McpServerId::new();
    for write in [
        create_mcp(&scope, "docs"),
        edit_mcp(&scope, id, DateTime::UNIX_EPOCH, "x"),
        delete_mcp(&scope, id),
    ] {
        assert_eq!(
            serve(&backend, &write).await.err(),
            Some(StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned())),
            "{}",
            write.name()
        );
    }
}

#[test]
fn mcp_request_names_match_the_name_arms() {
    let scope = htui_scope();
    let id = McpServerId::new();
    let samples = [
        create_mcp(&scope, "docs"),
        edit_mcp(&scope, id, DateTime::UNIX_EPOCH, ""),
        delete_mcp(&scope, id),
    ];
    let names: Vec<&str> = samples.iter().map(StoreRequest::name).collect();
    assert_eq!(names, MCP_REQUEST_NAMES);
    let outcomes = [
        McpServerWrite::Created {
            server: id,
            name: String::new(),
        },
        McpServerWrite::Edited {
            server: id,
            name: String::new(),
        },
        McpServerWrite::Deleted {
            server: id,
            bindings: 0,
        },
    ];
    for (outcome, request) in outcomes.iter().zip(&samples) {
        assert_eq!(outcome.request_name(), request.name(), "{outcome:?}");
    }
}

fn command_draft(name: &str) -> CommandDraft {
    CommandDraft {
        name: name.to_owned(),
        description: format!("{name}, briefly"),
        body: format!("Do the {name} thing.\n"),
    }
}

fn create_command(scope: &Scope, name: &str) -> StoreRequest {
    StoreRequest::CreateCommand {
        scope: scope.clone(),
        draft: Box::new(command_draft(name)),
    }
}

fn edit_command(
    scope: &Scope,
    id: CommandId,
    expected: DateTime<Utc>,
    description: &str,
) -> StoreRequest {
    StoreRequest::EditCommand {
        scope: scope.clone(),
        id,
        expected,
        patch: Box::new(CommandPatch {
            description: Some(description.to_owned()),
            ..CommandPatch::default()
        }),
    }
}

fn delete_command(scope: &Scope, id: CommandId) -> StoreRequest {
    StoreRequest::DeleteCommand {
        scope: scope.clone(),
        id,
    }
}

fn preset_draft(name: &str) -> EnvPresetDraft {
    EnvPresetDraft {
        name: name.to_owned(),
        description: format!("{name}, briefly"),
        entries: vec![
            ("RUST_LOG".to_owned(), EnvValue::Literal("debug".to_owned())),
            ("DOCS_TOKEN".to_owned(), EnvValue::Secret("docs".to_owned())),
        ],
    }
}

fn create_preset(scope: &Scope, name: &str) -> StoreRequest {
    StoreRequest::CreateEnvPreset {
        scope: scope.clone(),
        draft: Box::new(preset_draft(name)),
    }
}

fn edit_preset(
    scope: &Scope,
    id: EnvPresetId,
    expected: DateTime<Utc>,
    description: &str,
) -> StoreRequest {
    StoreRequest::EditEnvPreset {
        scope: scope.clone(),
        id,
        expected,
        patch: Box::new(EnvPresetPatch {
            description: Some(description.to_owned()),
            ..EnvPresetPatch::default()
        }),
    }
}

fn delete_preset(scope: &Scope, id: EnvPresetId) -> StoreRequest {
    StoreRequest::DeleteEnvPreset {
        scope: scope.clone(),
        id,
    }
}

/// The snapshot and outcome of a `CommandWritten` reply whose re-read succeeded.
async fn applied_command(
    backend: &Backend,
    request: &StoreRequest,
) -> (SkillsSnapshot, CommandWrite) {
    match serve(backend, request).await {
        Ok(StoreReply::CommandWritten {
            snapshot: Ok(snapshot),
            outcome,
        }) => (*snapshot, outcome),
        other => panic!("{} answered {other:?}", request.name()),
    }
}

/// The snapshot and outcome of an `EnvPresetWritten` reply whose re-read succeeded.
async fn applied_preset(
    backend: &Backend,
    request: &StoreRequest,
) -> (SkillsSnapshot, EnvPresetWrite) {
    match serve(backend, request).await {
        Ok(StoreReply::EnvPresetWritten {
            snapshot: Ok(snapshot),
            outcome,
        }) => (*snapshot, outcome),
        other => panic!("{} answered {other:?}", request.name()),
    }
}

#[tokio::test]
async fn create_edit_delete_a_command() {
    let backend = demo();
    let scope = platform_scope(&backend).await;

    let (snapshot, outcome) = applied_command(&backend, &create_command(&scope, "review")).await;
    let CommandWrite::Created { command, name } = outcome else {
        panic!("a create answers `Created`, not {outcome:?}")
    };
    assert_eq!(name, "review");
    let row = snapshot.command(command).expect("the re-read holds it");
    assert_eq!(row.body, "Do the review thing.\n");
    assert_eq!(
        row.created_by,
        backend.this_user().await.expect("this user"),
        "the worker fills `created_by`"
    );
    assert_eq!(
        snapshot.command_by_name("review").map(|row| row.id),
        Some(command)
    );

    let token = row.updated_at;
    let (snapshot, outcome) =
        applied_command(&backend, &edit_command(&scope, command, token, "Review it")).await;
    assert_eq!(
        outcome,
        CommandWrite::Edited {
            command,
            name: "review".to_owned()
        }
    );
    let row = snapshot.command(command).expect("still there");
    assert_eq!(row.description, "Review it");
    assert!(row.updated_at > token, "the store stamped the edit");

    let (snapshot, outcome) = applied_command(&backend, &delete_command(&scope, command)).await;
    assert_eq!(
        outcome,
        CommandWrite::Deleted {
            command,
            bindings: 0
        }
    );
    assert!(snapshot.commands.is_empty());
}

#[tokio::test]
async fn create_edit_delete_an_env_preset() {
    let backend = demo();
    let scope = platform_scope(&backend).await;

    let (snapshot, outcome) = applied_preset(&backend, &create_preset(&scope, "debug")).await;
    let EnvPresetWrite::Created { preset, name } = outcome else {
        panic!("a create answers `Created`, not {outcome:?}")
    };
    assert_eq!(name, "debug");
    let row = snapshot.env_preset(preset).expect("the re-read holds it");
    assert_eq!(row.entries, preset_draft("debug").entries, "in their order");
    assert_eq!(
        row.created_by,
        backend.this_user().await.expect("this user"),
        "the worker fills `created_by`"
    );
    assert_eq!(
        snapshot.env_preset_by_name("debug").map(|row| row.id),
        Some(preset)
    );

    let token = row.updated_at;
    let (snapshot, outcome) =
        applied_preset(&backend, &edit_preset(&scope, preset, token, "Loud logs")).await;
    assert_eq!(
        outcome,
        EnvPresetWrite::Edited {
            preset,
            name: "debug".to_owned()
        }
    );
    let row = snapshot.env_preset(preset).expect("still there");
    assert_eq!(row.description, "Loud logs");
    assert!(row.updated_at > token, "the store stamped the edit");

    let (snapshot, outcome) = applied_preset(&backend, &delete_preset(&scope, preset)).await;
    assert_eq!(
        outcome,
        EnvPresetWrite::Deleted {
            preset,
            bindings: 0
        }
    );
    assert!(snapshot.env_presets.is_empty());
}

/// A refusal that is no lost token (a bad or taken name, a bad entry) stays an error.
#[tokio::test]
async fn a_command_or_preset_refusal_is_an_error_not_a_stale() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    applied_command(&backend, &create_command(&scope, "review")).await;
    applied_preset(&backend, &create_preset(&scope, "debug")).await;

    for bad in ["review", "Review", "-review"] {
        let err = serve(&backend, &create_command(&scope, bad))
            .await
            .expect_err("refused");
        assert!(matches!(err, StoreError::Constraint(_)), "{bad}: {err:?}");
    }
    let mut leaky = preset_draft("leaky");
    leaky.entries = vec![("API_TOKEN".to_owned(), EnvValue::Literal("x".to_owned()))];
    for request in [
        create_preset(&scope, "debug"),
        create_preset(&scope, "Debug"),
        StoreRequest::CreateEnvPreset {
            scope: scope.clone(),
            draft: Box::new(leaky),
        },
    ] {
        let err = serve(&backend, &request).await.expect_err("refused");
        assert!(matches!(err, StoreError::Constraint(_)), "{err:?}");
    }
}

#[tokio::test]
async fn a_stale_command_edit_answers_stale() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let (snapshot, outcome) = applied_command(&backend, &create_command(&scope, "review")).await;
    let CommandWrite::Created { command, .. } = outcome else {
        panic!("{outcome:?}")
    };
    let token = snapshot.command(command).expect("created").updated_at;
    applied_command(&backend, &edit_command(&scope, command, token, "first")).await;

    // The spent token: stale, the snapshot is the fresh one, the other writer's text stands.
    let (snapshot, what) = stale(&backend, &edit_command(&scope, command, token, "second")).await;
    assert_eq!(what, StaleWhat::Command(command));
    assert_eq!(
        snapshot.command(command).expect("kept").description,
        "first"
    );

    // A command that is gone: edit and delete both answer stale for it.
    let gone = CommandId::new();
    for request in [
        edit_command(&scope, gone, token, "x"),
        delete_command(&scope, gone),
    ] {
        let (_, what) = stale(&backend, &request).await;
        assert_eq!(what, StaleWhat::Command(gone), "{}", request.name());
    }
}

#[tokio::test]
async fn a_stale_env_preset_edit_answers_stale() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let (snapshot, outcome) = applied_preset(&backend, &create_preset(&scope, "debug")).await;
    let EnvPresetWrite::Created { preset, .. } = outcome else {
        panic!("{outcome:?}")
    };
    let token = snapshot.env_preset(preset).expect("created").updated_at;
    applied_preset(&backend, &edit_preset(&scope, preset, token, "first")).await;

    let (snapshot, what) = stale(&backend, &edit_preset(&scope, preset, token, "second")).await;
    assert_eq!(what, StaleWhat::EnvPreset(preset));
    assert_eq!(
        snapshot.env_preset(preset).expect("kept").description,
        "first"
    );

    let gone = EnvPresetId::new();
    for request in [
        edit_preset(&scope, gone, token, "x"),
        delete_preset(&scope, gone),
    ] {
        let (_, what) = stale(&backend, &request).await;
        assert_eq!(what, StaleWhat::EnvPreset(gone), "{}", request.name());
    }
}

#[tokio::test]
async fn the_snapshot_lists_commands_presets_and_their_bindings() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let before = read(&backend, &scope).await;
    assert!(before.commands.is_empty(), "the demo holds no command");
    assert!(before.env_presets.is_empty(), "the demo holds no preset");

    let (_, outcome) = applied_command(&backend, &create_command(&scope, "review")).await;
    let CommandWrite::Created { command, .. } = outcome else {
        panic!("{outcome:?}")
    };
    applied_command(&backend, &create_command(&scope, "audit")).await;
    let (_, outcome) = applied_preset(&backend, &create_preset(&scope, "debug")).await;
    let EnvPresetWrite::Created { preset, .. } = outcome else {
        panic!("{outcome:?}")
    };
    applied_preset(&backend, &create_preset(&scope, "ci")).await;

    let command_key = BindingKey::global(command);
    applied(
        &backend,
        &bind(&scope, command_key, None, BindingChange::Attach(always())),
    )
    .await;
    let preset_key = BindingKey::global(preset);
    let (snapshot, _) = applied(
        &backend,
        &bind(&scope, preset_key, None, BindingChange::Attach(always())),
    )
    .await;

    let names: Vec<&str> = snapshot
        .commands
        .iter()
        .map(|row| row.name.as_str())
        .collect();
    assert_eq!(names, ["audit", "review"], "name byte order");
    let names: Vec<&str> = snapshot
        .env_presets
        .iter()
        .map(|row| row.name.as_str())
        .collect();
    assert_eq!(names, ["ci", "debug"], "name byte order");

    let row = snapshot.binding(command_key).expect("the command's row");
    assert!(
        snapshot.command_of(row).is_some_and(|c| c.id == command),
        "the row says which command it attaches"
    );
    assert!(snapshot.env_preset_of(row).is_none(), "and no preset");
    assert!(snapshot.mcp_server_of(row).is_none(), "and no server");
    let row = snapshot.binding(preset_key).expect("the preset's row");
    assert!(
        snapshot.env_preset_of(row).is_some_and(|p| p.id == preset),
        "the row says which preset it attaches"
    );
    assert!(snapshot.command_of(row).is_none(), "and no command");
    assert_eq!(snapshot.global.len(), 2);

    // Deleting each takes its binding with it, and says how many.
    let (_, outcome) = applied_command(&backend, &delete_command(&scope, command)).await;
    assert_eq!(
        outcome,
        CommandWrite::Deleted {
            command,
            bindings: 1
        }
    );
    let (snapshot, outcome) = applied_preset(&backend, &delete_preset(&scope, preset)).await;
    assert_eq!(
        outcome,
        EnvPresetWrite::Deleted {
            preset,
            bindings: 1
        }
    );
    assert!(snapshot.global.is_empty());
}

#[tokio::test]
async fn offline_command_and_preset_writes_are_refused() {
    let (_dir, backend) = offline().await;
    let scope = htui_scope();
    let command = CommandId::new();
    let preset = EnvPresetId::new();
    for write in [
        create_command(&scope, "review"),
        edit_command(&scope, command, DateTime::UNIX_EPOCH, "x"),
        delete_command(&scope, command),
        create_preset(&scope, "debug"),
        edit_preset(&scope, preset, DateTime::UNIX_EPOCH, "x"),
        delete_preset(&scope, preset),
    ] {
        assert_eq!(
            serve(&backend, &write).await.err(),
            Some(StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned())),
            "{}",
            write.name()
        );
    }
}

#[test]
fn command_request_names_match_the_name_arms() {
    let scope = htui_scope();
    let id = CommandId::new();
    let samples = [
        create_command(&scope, "review"),
        edit_command(&scope, id, DateTime::UNIX_EPOCH, ""),
        delete_command(&scope, id),
    ];
    let names: Vec<&str> = samples.iter().map(StoreRequest::name).collect();
    assert_eq!(names, COMMAND_REQUEST_NAMES);
    let outcomes = [
        CommandWrite::Created {
            command: id,
            name: String::new(),
        },
        CommandWrite::Edited {
            command: id,
            name: String::new(),
        },
        CommandWrite::Deleted {
            command: id,
            bindings: 0,
        },
    ];
    for (outcome, request) in outcomes.iter().zip(&samples) {
        assert_eq!(outcome.request_name(), request.name(), "{outcome:?}");
    }
}

#[test]
fn env_preset_request_names_match_the_name_arms() {
    let scope = htui_scope();
    let id = EnvPresetId::new();
    let samples = [
        create_preset(&scope, "debug"),
        edit_preset(&scope, id, DateTime::UNIX_EPOCH, ""),
        delete_preset(&scope, id),
    ];
    let names: Vec<&str> = samples.iter().map(StoreRequest::name).collect();
    assert_eq!(names, ENV_PRESET_REQUEST_NAMES);
    let outcomes = [
        EnvPresetWrite::Created {
            preset: id,
            name: String::new(),
        },
        EnvPresetWrite::Edited {
            preset: id,
            name: String::new(),
        },
        EnvPresetWrite::Deleted {
            preset: id,
            bindings: 0,
        },
    ];
    for (outcome, request) in outcomes.iter().zip(&samples) {
        assert_eq!(outcome.request_name(), request.name(), "{outcome:?}");
    }
}

/// MOD-128 M1 T4: the demo with the tools catalogue seeded, as a connect seeds Postgres.
async fn seeded() -> Backend {
    let store = MemStore::demo();
    let actor = store.this_user().expect("the demo holds its user");
    store
        .seed_bundles(bundled(), actor)
        .await
        .expect("the catalogue seeds the demo");
    Backend::memory(store)
}

fn set_switch(
    project: ProjectId,
    entry: &str,
    part: Option<&str>,
    enabled: Option<bool>,
) -> StoreRequest {
    StoreRequest::SetBundleSwitch {
        project,
        entry: entry.to_owned(),
        part: part.map(str::to_owned),
        enabled,
    }
}

fn switch(project: ProjectId, entry: &str, part: Option<&str>, enabled: bool) -> BundleSwitch {
    BundleSwitch {
        project,
        entry: entry.to_owned(),
        part: part.map(str::to_owned),
        enabled,
    }
}

/// The project and switches of a `BundleSwitched` reply, or a panic naming what came back.
async fn switched(backend: &Backend, request: &StoreRequest) -> (ProjectId, Vec<BundleSwitch>) {
    match serve(backend, request).await {
        Ok(StoreReply::BundleSwitched {
            project,
            switches: Ok(switches),
        }) => (project, switches),
        other => panic!("{} answered {other:?}", request.name()),
    }
}

/// MOD-59 D5 for a switch (MOD-128 M1 R1c): a re-read that fails after the switch landed
/// still answers `BundleSwitched`, the failure rendered as `Failed` would render it. `MemStore`
/// cannot fail a read inside one `serve`, so the mapping is pinned here.
#[test]
fn a_switch_reread_that_fails_still_answers_switched() {
    let reply = bundle_switched(
        ids::PROJECT_HTUI,
        Err(StoreError::Unreachable("gone".to_owned())),
    );
    match reply {
        StoreReply::BundleSwitched {
            project,
            switches: Err(message),
        } => {
            assert_eq!(project, ids::PROJECT_HTUI);
            assert_eq!(message, "store unreachable: gone");
        }
        other => panic!("a landed switch answers `BundleSwitched`, not {other:?}"),
    }
    let rows = vec![switch(ids::PROJECT_HTUI, "gortex", None, false)];
    match bundle_switched(ids::PROJECT_HTUI, Ok(rows.clone())) {
        StoreReply::BundleSwitched {
            project,
            switches: Ok(switches),
        } => assert_eq!((project, switches), (ids::PROJECT_HTUI, rows)),
        other => panic!("a re-read switch answers its rows, not {other:?}"),
    }
}

/// MOD-128 M1 T4 (plan D11): the Skills read carries the stored entries with their links, the
/// scope projects' switches, and each scope project's slug, type and `coding`; every linked
/// server is in the server list beside them.
#[tokio::test]
async fn the_snapshot_carries_the_entries_switches_and_project_types() {
    let backend = seeded().await;
    let writer = backend.writer().expect("the demo has a writer");
    writer
        .set_bundle_switch(ids::PROJECT_AGY, "serena", None, Some(true))
        .await
        .expect("agy switches serena on");
    let scope = platform_scope(&backend).await;

    let snapshot = read(&backend, &scope).await;

    let bundles = &snapshot.bundles;
    let keys: Vec<&str> = bundles.entries.iter().map(|e| e.key.as_str()).collect();
    assert_eq!(keys, ["gortex", "graphify", "headroom", "serena"]);
    for entry in &bundles.entries {
        assert_eq!(entry.revision, bundled().revision, "{entry:?}");
        let parts: Vec<&str> = entry.parts.iter().map(|p| p.part.as_str()).collect();
        assert_eq!(parts, ["mcp"], "{entry:?}");
        for link in &entry.parts {
            assert!(
                snapshot.mcp_server(link.server).is_some(),
                "{entry:?}: a linked server is in the list"
            );
        }
    }
    assert_eq!(
        bundles.switches,
        vec![switch(ids::PROJECT_AGY, "serena", None, true)]
    );
    let projects: Vec<(ProjectId, &str, &str, bool)> = bundles
        .projects
        .iter()
        .map(|p| {
            (
                p.project,
                p.slug.as_str(),
                p.project_type.as_str(),
                p.coding,
            )
        })
        .collect();
    assert_eq!(
        projects,
        [
            (ids::PROJECT_HTUI, "htui", "software", true),
            (ids::PROJECT_AGY, "agy", "software", true),
        ]
    );
}

/// Plan D8: a type slug no `project_type` row holds reads non-coding.
#[test]
fn an_unknown_project_type_reads_non_coding() {
    let at = DateTime::UNIX_EPOCH;
    let row = |slug: &str, coding: bool| ProjectType {
        slug: slug.to_owned(),
        name: slug.to_owned(),
        description: String::new(),
        coding,
        builtin: true,
        selectable: true,
        seed: None,
        seed_version: 1,
        created_by: None,
        created_at: at,
        updated_at: at,
    };
    let types = [row("software", true), row("research", false)];
    assert!(coding_of(&types, "software"));
    assert!(!coding_of(&types, "research"));
    assert!(!coding_of(&types, "gone"));
}

/// Plan D11: the write answers the project's switches re-read, and only that project's.
#[tokio::test]
async fn set_bundle_switch_answers_the_projects_switches() {
    let backend = seeded().await;
    backend
        .writer()
        .expect("the demo has a writer")
        .set_bundle_switch(ids::PROJECT_AGY, "headroom", None, Some(true))
        .await
        .expect("agy switches headroom on");

    let (project, switches) = switched(
        &backend,
        &set_switch(ids::PROJECT_HTUI, "gortex", Some("mcp"), Some(false)),
    )
    .await;
    assert_eq!(project, ids::PROJECT_HTUI);
    assert_eq!(
        switches,
        vec![switch(ids::PROJECT_HTUI, "gortex", Some("mcp"), false)]
    );

    let (_, switches) = switched(
        &backend,
        &set_switch(ids::PROJECT_HTUI, "gortex", None, Some(false)),
    )
    .await;
    assert_eq!(
        switches,
        vec![
            switch(ids::PROJECT_HTUI, "gortex", None, false),
            switch(ids::PROJECT_HTUI, "gortex", Some("mcp"), false),
        ],
        "the entry's own switch first"
    );
}

/// Plan D8: `None` clears a switch, and the reply no longer lists it.
#[tokio::test]
async fn clearing_a_switch_answers_without_it() {
    let backend = seeded().await;
    let on = set_switch(ids::PROJECT_HTUI, "graphify", None, Some(true));
    let (_, switches) = switched(&backend, &on).await;
    assert_eq!(
        switches,
        vec![switch(ids::PROJECT_HTUI, "graphify", None, true)]
    );

    let clear = set_switch(ids::PROJECT_HTUI, "graphify", None, None);
    let (project, switches) = switched(&backend, &clear).await;
    assert_eq!(project, ids::PROJECT_HTUI);
    assert!(switches.is_empty(), "{switches:?}");
    let scope = htui_scope();
    assert!(read(&backend, &scope).await.bundles.switches.is_empty());
}

/// B-11: a store refusal is `Failed` under the request's name, carrying the sentence bare
/// (never `constraint violated: …`).
#[tokio::test]
async fn a_switch_on_an_unlinked_part_answers_the_store_sentence() {
    let backend = seeded().await;
    let request = set_switch(ids::PROJECT_HTUI, "gortex", Some("daemon"), Some(false));
    let sentence = bundle_part_not_switchable("gortex", "daemon");

    match serve(&backend, &request).await {
        Ok(StoreReply::Failed { request, message }) => {
            assert_eq!(request, BUNDLE_REQUEST_NAMES[0]);
            assert_eq!(message, sentence);
        }
        other => panic!("a switch on an observed part is refused, not {other:?}"),
    }
    match store_worker::serve(&backend, &request).await {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, BUNDLE_REQUEST_NAMES[0]);
            assert_eq!(message, sentence);
        }
        other => panic!("a switch on an observed part is refused, not {other:?}"),
    }
    assert!(
        read(&backend, &htui_scope())
            .await
            .bundles
            .switches
            .is_empty()
    );
}

/// Plan D7, D11: an owned server names its entry and part; a person's row names none.
#[tokio::test]
async fn bundle_owner_names_the_entry_of_an_owned_server() {
    let backend = seeded().await;
    let scope = platform_scope(&backend).await;
    let (snapshot, _) = applied_mcp(&backend, &create_mcp(&scope, "docs")).await;

    let owned = snapshot
        .mcp_by_name("gortex")
        .expect("the seed created the gortex server");
    assert_eq!(snapshot.bundle_owner(owned.id), Some(("gortex", "mcp")));
    let own = snapshot.mcp_by_name("docs").expect("the person's server");
    assert_eq!(snapshot.bundle_owner(own.id), None);
    assert_eq!(snapshot.bundle_owner(McpServerId::new()), None);
}

/// Plan D10: the tables are not mirrored, so offline the write is refused before anything is
/// sent, with the unreachable-database sentence, under its own name.
#[tokio::test]
async fn offline_the_switch_is_unreachable() {
    let (_root, backend) = offline().await;
    let request = set_switch(ids::PROJECT_HTUI, "gortex", None, Some(false));

    assert_eq!(
        serve(&backend, &request).await.err(),
        Some(StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()))
    );
    match store_worker::serve(&backend, &request).await {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, BUNDLE_REQUEST_NAMES[0]);
            assert!(message.contains(DATABASE_UNREACHABLE), "{message}");
        }
        other => panic!("an offline switch is refused, not {other:?}"),
    }
}

#[test]
fn bundle_request_names_match_the_name_arms() {
    let samples = [set_switch(ids::PROJECT_HTUI, "gortex", None, None)];
    let names: Vec<&str> = samples.iter().map(StoreRequest::name).collect();
    assert_eq!(names, BUNDLE_REQUEST_NAMES);
}

/// A request that is not one of the six is refused by name rather than served.
#[tokio::test]
async fn a_foreign_request_is_refused_by_name() {
    let backend = demo();
    assert_eq!(
        serve(&backend, &StoreRequest::Workspaces).await.err(),
        Some(StoreError::Backend(
            "not a skills request: workspaces".to_owned()
        ))
    );
}
