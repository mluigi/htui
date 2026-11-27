//! MOD-130 M1: item, project, graph and default targets, retire and delete, a run's target and
//! driving box.

use super::*;

/// MOD-130 M1 T3 (D11, blueprint B3): the item's target is a spec field under `version`. A mint
/// carries it; `update_item` sets it to another target and back to inherit, each a new version;
/// a spent version diverges before any refusal; an id that names no target is
/// `references_no_row("item.target_id", …)` at mint and at edit, and writes nothing.
pub(super) async fn item_target_is_a_spec_field<S: WriteStore>(store: &S) {
    const CASE: &str = "item_target_is_a_spec_field";
    let first = store
        .create_target(new_target("first", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    let other = store
        .create_target(new_target(
            "other",
            TargetKind::Ssh,
            json!({"host": "build"}),
        ))
        .await
        .expect(CASE);

    let minted = store
        .mint_item(NewItem {
            target_id: Some(first.id),
            ..new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "targeted")
        })
        .await
        .expect(CASE);
    assert_eq!(
        minted.target_id,
        Some(first.id),
        "{CASE}: the mint carries it"
    );
    assert_eq!(
        store.item(minted.id).await.expect(CASE),
        Some(minted.clone()),
        "{CASE}: item() reads it back"
    );
    let local = store
        .mint_item(NewItem {
            target_id: Some(seed::LOCAL_TARGET_ID),
            ..new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "on this box")
        })
        .await
        .expect(CASE);
    assert_eq!(
        local.target_id,
        Some(seed::LOCAL_TARGET_ID),
        "{CASE}: the local target is a target like any other"
    );

    let patch = |target_id: Option<TargetId>| ItemPatch {
        target_id: Some(target_id),
        author_id: ids::USER,
        box_id: Some(ids::BOX),
        reason: EditReason::Edited.as_str().to_owned(),
        ..ItemPatch::default()
    };
    let UpdateOutcome::Updated(moved) = store
        .update_item(minted.id, minted.version, patch(Some(other.id)))
        .await
        .expect(CASE)
    else {
        panic!("{CASE}: an edit at the current version lands")
    };
    assert_eq!(moved.target_id, Some(other.id), "{CASE}: another target");
    assert_eq!(
        moved.version,
        minted.version + 1,
        "{CASE}: the version moves"
    );
    assert_eq!(moved.title, minted.title, "{CASE}: nothing else moves");
    let UpdateOutcome::Updated(inherit) = store
        .update_item(minted.id, moved.version, patch(None))
        .await
        .expect(CASE)
    else {
        panic!("{CASE}: back to inherit lands")
    };
    assert_eq!(inherit.target_id, None, "{CASE}: back to inherit (D3)");
    assert_eq!(
        inherit.version,
        moved.version + 1,
        "{CASE}: the version moves"
    );
    assert_eq!(
        store.item(minted.id).await.expect(CASE),
        Some(inherit.clone()),
        "{CASE}: item() reads the head"
    );

    // A spent version diverges first, even with a target that names no row (B3).
    let UpdateOutcome::Diverged { head, ancestor } = store
        .update_item(minted.id, moved.version, patch(Some(TargetId::new())))
        .await
        .expect(CASE)
    else {
        panic!("{CASE}: a spent version diverges")
    };
    assert_eq!(head, inherit, "{CASE}: the head is unchanged");
    assert_eq!(ancestor.version, moved.version, "{CASE}: ancestor version");

    let unknown = TargetId::new();
    constraint_exactly(
        CASE,
        store
            .update_item(minted.id, inherit.version, patch(Some(unknown)))
            .await,
        &references_no_row("item.target_id", unknown, "target"),
        "an edit to an unknown target",
    );
    constraint_exactly(
        CASE,
        store
            .update_item(
                minted.id,
                inherit.version,
                ItemPatch {
                    title: Some("half applied".to_owned()),
                    kind_id: Some(ids::KIND_HTUI_ANA),
                    ..patch(Some(unknown))
                },
            )
            .await,
        &references_no_row("item.target_id", unknown, "target"),
        "an edit to an unknown target beside a kind and a title",
    );
    assert_eq!(
        store.item(minted.id).await.expect(CASE),
        Some(inherit.clone()),
        "{CASE}: a refused edit writes nothing"
    );
    constraint_exactly(
        CASE,
        store
            .mint_item(NewItem {
                target_id: Some(unknown),
                ..new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "nowhere")
            })
            .await,
        &references_no_row("item.target_id", unknown, "target"),
        "a mint naming an unknown target",
    );
    let next = store
        .mint_item(new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "after"))
        .await
        .expect(CASE);
    assert_eq!(
        next.key_number,
        local.key_number + 1,
        "{CASE}: a refused mint consumes no key number"
    );
    assert_eq!(next.target_id, None, "{CASE}: a plain mint inherits");
}

/// `project(id)`, which the fixture holds (MOD-130 M1 T4).
pub(super) async fn project_now<S: WriteStore>(case: &str, store: &S, id: ProjectId) -> Project {
    store
        .project(id)
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: project {id} is stored"))
}

/// Each project graph's `(id, revision)` (MOD-130 M1 T4).
pub(super) async fn graph_revisions<S: WriteStore>(
    case: &str,
    store: &S,
    project: ProjectId,
) -> Vec<(StepGraphId, i64)> {
    store
        .step_graphs(project)
        .await
        .expect(case)
        .into_iter()
        .map(|graph| (graph.id, graph.revision))
        .collect()
}

/// MOD-130 M1 T4 (D3, D5, P6): a project's target and a workspace's scope row's target (the
/// workspace level) are each a compare-and-set on `updated_at`: set, cleared to inherit, and a
/// spent token is `Stale` with the row as it is now. The scope row's value reads back on
/// `project(scope_id)`, and no graph's `revision` moves. An unknown project is `NotFound`, and a
/// target that names no row is `references_no_row`.
pub(super) async fn project_and_scope_row_targets_are_cas<S: WriteStore>(store: &S) {
    const CASE: &str = "project_and_scope_row_targets_are_cas";
    let docker = store
        .create_target(new_target("level docker", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    let revisions = graph_revisions(CASE, store, ids::PROJECT_HTUI).await;

    for id in [ids::PROJECT_HTUI, ids::PROJECT_SCOPE_PLATFORM] {
        let row = project_now(CASE, store, id).await;
        assert_eq!(
            row.target_id, None,
            "{CASE}: {} inherits at first",
            row.slug
        );
        let set = applied(
            CASE,
            store
                .set_project_target(id, row.updated_at, Some(docker.id))
                .await
                .expect(CASE),
        );
        assert_eq!(set.target_id, Some(docker.id), "{CASE}: {} set", row.slug);
        assert!(
            set.updated_at > row.updated_at,
            "{CASE}: {} updated_at moves",
            row.slug
        );
        assert_eq!(
            Project {
                target_id: None,
                updated_at: row.updated_at,
                ..set.clone()
            },
            row,
            "{CASE}: {} moves target_id and updated_at only",
            row.slug
        );
        assert_eq!(
            project_now(CASE, store, id).await,
            set,
            "{CASE}: {} reads back on project()",
            row.slug
        );

        let current = stale(
            CASE,
            store
                .set_project_target(id, row.updated_at, None)
                .await
                .expect(CASE),
        );
        assert_eq!(current, set, "{CASE}: a spent token is Stale with the row");
        assert_eq!(
            project_now(CASE, store, id).await,
            set,
            "{CASE}: a stale set writes nothing"
        );

        let local = applied(
            CASE,
            store
                .set_project_target(id, set.updated_at, Some(seed::LOCAL_TARGET_ID))
                .await
                .expect(CASE),
        );
        assert_eq!(
            local.target_id,
            Some(seed::LOCAL_TARGET_ID),
            "{CASE}: the local target is a level's value like any other"
        );
        let cleared = applied(
            CASE,
            store
                .set_project_target(id, local.updated_at, None)
                .await
                .expect(CASE),
        );
        assert_eq!(cleared.target_id, None, "{CASE}: back to inherit (D3)");
        assert_eq!(
            project_now(CASE, store, id).await,
            cleared,
            "{CASE}: the clear reads back"
        );

        let unknown = TargetId::new();
        constraint_exactly(
            CASE,
            store
                .set_project_target(id, cleared.updated_at, Some(unknown))
                .await,
            &references_no_row("project.target_id", unknown, "target"),
            "a target that names no row",
        );
        constraint_exactly(
            CASE,
            store
                .set_project_target(id, DateTime::UNIX_EPOCH, Some(unknown))
                .await,
            &references_no_row("project.target_id", unknown, "target"),
            "a target that names no row wins over a spent token",
        );
        assert_eq!(
            project_now(CASE, store, id).await,
            cleared,
            "{CASE}: a refusal writes nothing"
        );
    }

    let nowhere = ProjectId::new();
    match store
        .set_project_target(nowhere, DateTime::UNIX_EPOCH, Some(docker.id))
        .await
    {
        Err(StoreError::NotFound { entity, id }) => {
            assert_eq!((entity, id), ("project", nowhere.to_string()), "{CASE}");
        }
        other => panic!("{CASE}: an unknown project is NotFound, got {other:?}"),
    }
    assert_eq!(
        graph_revisions(CASE, store, ids::PROJECT_HTUI).await,
        revisions,
        "{CASE}: a project's target moves no graph's revision"
    );
}

/// MOD-130 M1 T4 (D11, P6, blueprint B9): `set_graph_target` is a compare-and-set on
/// `updated_at` that bumps `revision` by exactly one and moves `updated_at`; a spent token is
/// `Stale` with the revision unchanged; `replace_graph` never writes `target_id`.
pub(super) async fn graph_target_bumps_revision<S: WriteStore>(store: &S) {
    const CASE: &str = "graph_target_bumps_revision";
    let docker = store
        .create_target(new_target("graph docker", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    let other = store
        .create_target(new_target("graph ssh", TargetKind::Ssh, json!({})))
        .await
        .expect(CASE);
    let graph = store
        .create_step_graph(scoped_graph(
            GraphScope::Project(ids::PROJECT_HTUI),
            "targeted",
            false,
        ))
        .await
        .expect(CASE);
    assert_eq!(graph.target_id, None, "{CASE}: a fresh graph inherits");

    let set = applied(
        CASE,
        store
            .set_graph_target(graph.id, graph.updated_at, Some(docker.id))
            .await
            .expect(CASE),
    );
    assert_eq!(set.target_id, Some(docker.id), "{CASE}: set");
    assert_eq!(set.revision, graph.revision + 1, "{CASE}: revision + 1");
    assert!(
        set.updated_at > graph.updated_at,
        "{CASE}: updated_at moves"
    );
    assert_eq!(
        StepGraph {
            target_id: None,
            revision: graph.revision,
            updated_at: graph.updated_at,
            ..set.clone()
        },
        graph,
        "{CASE}: target_id, revision and updated_at move, nothing else"
    );
    assert_eq!(
        body_now(CASE, store, graph.id).await.graph,
        set,
        "{CASE}: graph_body reads the set"
    );

    let current = stale(
        CASE,
        store
            .set_graph_target(graph.id, graph.updated_at, None)
            .await
            .expect(CASE),
    );
    assert_eq!(current, set, "{CASE}: a spent token is Stale with the row");
    assert_eq!(
        body_now(CASE, store, graph.id).await.graph.revision,
        set.revision,
        "{CASE}: a stale set bumps nothing"
    );

    // Blueprint B9: `replace_graph` writes name and description, never `target_id`.
    let mut body = body_now(CASE, store, graph.id).await;
    body.graph.target_id = Some(other.id);
    let replaced = applied(
        CASE,
        Box::pin(store.replace_graph(graph.id, body.graph.revision, body))
            .await
            .expect(CASE),
    );
    assert_eq!(
        replaced.graph.target_id,
        Some(docker.id),
        "{CASE}: replace_graph keeps the stored target"
    );
    let replaced = body_now(CASE, store, graph.id).await.graph;
    assert_eq!(
        (replaced.target_id, replaced.revision),
        (Some(docker.id), set.revision + 1),
        "{CASE}: replace_graph bumps and keeps the target"
    );

    let cleared = applied(
        CASE,
        store
            .set_graph_target(graph.id, replaced.updated_at, None)
            .await
            .expect(CASE),
    );
    assert_eq!(
        (cleared.target_id, cleared.revision),
        (None, replaced.revision + 1),
        "{CASE}: a clear bumps too"
    );

    let unknown = TargetId::new();
    constraint_exactly(
        CASE,
        store
            .set_graph_target(graph.id, cleared.updated_at, Some(unknown))
            .await,
        &references_no_row("step_graph.target_id", unknown, "target"),
        "a target that names no row",
    );
    let nowhere = StepGraphId::new();
    match store
        .set_graph_target(nowhere, DateTime::UNIX_EPOCH, None)
        .await
    {
        Err(StoreError::NotFound { entity, id }) => {
            assert_eq!((entity, id), ("step_graph", nowhere.to_string()), "{CASE}");
        }
        other => panic!("{CASE}: an unknown graph is NotFound, got {other:?}"),
    }
    assert_eq!(
        body_now(CASE, store, graph.id).await.graph,
        cleared,
        "{CASE}: the refusals wrote and bumped nothing"
    );
}

/// MOD-130 M1 T4 (D3, P6, blueprint B11): the Settings default target is a compare-and-set on
/// its row's `updated_at` with `set_box_probe_spec`'s token rules: absent at first; "expect no
/// row" inserts once and is `Stale` over a row; a spent token is `Stale`; a clear with the
/// row's token deletes it; a clear with no token is refused before any read.
pub(super) async fn default_target_is_cas_on_updated_at<S: WriteStore>(store: &S) {
    const CASE: &str = "default_target_is_cas_on_updated_at";
    let docker = store
        .create_target(new_target("default docker", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    assert_eq!(
        store.default_target().await.expect(CASE),
        None,
        "{CASE}: no row at first, so the local target (D3)"
    );
    constraint_exactly(
        CASE,
        store.set_default_target(None, None).await,
        DEFAULT_TARGET_CLEAR_NEEDS_A_TOKEN,
        "a clear with no token",
    );

    let first = applied(
        CASE,
        store
            .set_default_target(Some(docker.id), None)
            .await
            .expect(CASE),
    )
    .expect("an applied insert carries the row");
    assert_eq!(first.target, docker.id, "{CASE}: the row names the target");
    assert_eq!(
        store.default_target().await.expect(CASE),
        Some(first),
        "{CASE}: the read-back is the row the insert returned"
    );
    assert_eq!(
        stale(
            CASE,
            store
                .set_default_target(Some(seed::LOCAL_TARGET_ID), None)
                .await
                .expect(CASE)
        ),
        Some(first),
        "{CASE}: a second \"expect no row\" is Stale carrying the row"
    );

    let unknown = TargetId::new();
    constraint_exactly(
        CASE,
        store
            .set_default_target(Some(unknown), Some(first.updated_at))
            .await,
        &references_no_row("app_setting.default_target", unknown, "target"),
        "a target that names no row",
    );

    let second = applied(
        CASE,
        store
            .set_default_target(Some(seed::LOCAL_TARGET_ID), Some(first.updated_at))
            .await
            .expect(CASE),
    )
    .expect("an applied replace carries the row");
    assert_eq!(
        second.target,
        seed::LOCAL_TARGET_ID,
        "{CASE}: the local target can be named"
    );
    assert!(
        second.updated_at > first.updated_at,
        "{CASE}: the token moves"
    );
    assert_eq!(
        stale(
            CASE,
            store
                .set_default_target(Some(docker.id), Some(first.updated_at))
                .await
                .expect(CASE)
        ),
        Some(second),
        "{CASE}: a spent token is Stale carrying the row"
    );

    assert_eq!(
        applied(
            CASE,
            store
                .set_default_target(None, Some(second.updated_at))
                .await
                .expect(CASE)
        ),
        None,
        "{CASE}: a clear answers Applied(None)"
    );
    assert_eq!(
        store.default_target().await.expect(CASE),
        None,
        "{CASE}: the row is gone"
    );
    assert_eq!(
        stale(
            CASE,
            store
                .set_default_target(None, Some(second.updated_at))
                .await
                .expect(CASE)
        ),
        None,
        "{CASE}: a clear of a gone row is Stale(None)"
    );
}

/// MOD-130 M1 T4 (D14, P9, blueprint B5): retire and delete refuse a target a project, a
/// workspace's scope row, a workflow, an item or the Settings default names, listing them
/// deduplicated and sorted by bytes. Once every level is cleared, retire sets `retired_at` and
/// `targets()` still lists the row; a target nothing names is deleted; the local target is
/// built in for both.
pub(super) async fn retire_and_delete_refuse_a_target_in_use<S: WriteStore>(store: &S) {
    const CASE: &str = "retire_and_delete_refuse_a_target_in_use";
    let busy = store
        .create_target(new_target("busy docker", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    let project = project_now(CASE, store, ids::PROJECT_HTUI).await;
    let project = applied(
        CASE,
        store
            .set_project_target(project.id, project.updated_at, Some(busy.id))
            .await
            .expect(CASE),
    );
    let scope = project_now(CASE, store, ids::PROJECT_SCOPE_PLATFORM).await;
    let scope = applied(
        CASE,
        store
            .set_project_target(scope.id, scope.updated_at, Some(busy.id))
            .await
            .expect(CASE),
    );
    let mut graphs = Vec::new();
    for (scope, name) in [
        (GraphScope::Project(ids::PROJECT_HTUI), "busy flow"),
        (GraphScope::Workspace(ids::WORKSPACE_PLATFORM), "busy flow"),
        (GraphScope::Library, "busy flow"),
    ] {
        let graph = store
            .create_step_graph(scoped_graph(scope, name, false))
            .await
            .expect(CASE);
        graphs.push(applied(
            CASE,
            store
                .set_graph_target(graph.id, graph.updated_at, Some(busy.id))
                .await
                .expect(CASE),
        ));
    }
    let item = store
        .mint_item(NewItem {
            target_id: Some(busy.id),
            ..new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "busy")
        })
        .await
        .expect(CASE);
    let ws_item = store
        .mint_item(NewItem {
            target_id: Some(busy.id),
            ..new_item(
                ids::PROJECT_SCOPE_PLATFORM,
                ids::KIND_SCOPE_PLATFORM_WS,
                "busy too",
            )
        })
        .await
        .expect(CASE);
    let default = applied(
        CASE,
        store
            .set_default_target(Some(busy.id), None)
            .await
            .expect(CASE),
    )
    .expect("an applied insert carries the row");

    let sentence = format!(
        "target busy docker is used by Settings default, item {} of project htui, item {} of \
         project platform, project htui, workflow busy flow in the library, workflow busy flow \
         of project htui, workflow busy flow of workspace platform, workspace platform; set them \
         to inherit or another target first",
        item.key, ws_item.key
    );
    assert_eq!(
        target_in_use(
            "busy docker",
            &[
                "workspace platform".to_owned(),
                "Settings default".to_owned(),
                "workspace platform".to_owned(),
            ]
        ),
        "target busy docker is used by Settings default, workspace platform; set them to \
         inherit or another target first",
        "{CASE}: labels are deduplicated and sorted by bytes"
    );
    constraint_exactly(
        CASE,
        store.retire_target(busy.id, busy.updated_at).await,
        &sentence,
        "a retire of a target in use",
    );
    constraint_exactly(
        CASE,
        store.retire_target(busy.id, DateTime::UNIX_EPOCH).await,
        &sentence,
        "in use wins over a spent token",
    );
    constraint_exactly(
        CASE,
        store.delete_target(busy.id).await,
        &sentence,
        "a delete of a target in use",
    );
    assert_eq!(
        store.target(busy.id).await.expect(CASE),
        busy,
        "{CASE}: a refusal writes nothing"
    );

    // Clear every level, then the retire lands.
    applied(
        CASE,
        store
            .set_project_target(project.id, project.updated_at, None)
            .await
            .expect(CASE),
    );
    applied(
        CASE,
        store
            .set_project_target(scope.id, scope.updated_at, None)
            .await
            .expect(CASE),
    );
    for graph in &graphs {
        applied(
            CASE,
            store
                .set_graph_target(graph.id, graph.updated_at, None)
                .await
                .expect(CASE),
        );
    }
    for minted in [&item, &ws_item] {
        let UpdateOutcome::Updated(_) = store
            .update_item(
                minted.id,
                minted.version,
                ItemPatch {
                    target_id: Some(None),
                    author_id: ids::USER,
                    box_id: Some(ids::BOX),
                    reason: EditReason::Edited.as_str().to_owned(),
                    ..ItemPatch::default()
                },
            )
            .await
            .expect(CASE)
        else {
            panic!("{CASE}: an item's clear lands")
        };
    }
    constraint_exactly(
        CASE,
        store.retire_target(busy.id, busy.updated_at).await,
        "target busy docker is used by Settings default; set them to inherit or another target \
         first",
        "the default alone still holds it",
    );
    applied(
        CASE,
        store
            .set_default_target(None, Some(default.updated_at))
            .await
            .expect(CASE),
    );

    let stale_row = stale(
        CASE,
        store
            .retire_target(busy.id, DateTime::UNIX_EPOCH)
            .await
            .expect(CASE),
    );
    assert_eq!(
        stale_row, busy,
        "{CASE}: a spent token is Stale with the row"
    );
    let retired = applied(
        CASE,
        store
            .retire_target(busy.id, busy.updated_at)
            .await
            .expect(CASE),
    );
    assert!(retired.retired_at.is_some(), "{CASE}: retired_at is set");
    assert!(
        retired.updated_at > busy.updated_at,
        "{CASE}: updated_at moves"
    );
    assert_eq!(
        Target {
            retired_at: None,
            updated_at: busy.updated_at,
            ..retired.clone()
        },
        busy,
        "{CASE}: retire moves retired_at and updated_at only"
    );
    assert_eq!(
        applied(
            CASE,
            store
                .retire_target(busy.id, retired.updated_at)
                .await
                .expect(CASE),
        ),
        retired,
        "{CASE}: a second retire is Applied, unchanged"
    );
    let listed = store.targets().await.expect(CASE);
    assert!(
        listed.contains(&retired),
        "{CASE}: targets() still lists a retired target (P10)"
    );

    let spare = store
        .create_target(new_target("spare docker", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    store.delete_target(spare.id).await.expect(CASE);
    match store.target(spare.id).await {
        Err(StoreError::NotFound { entity, id }) => {
            assert_eq!((entity, id), ("target", spare.id.to_string()), "{CASE}");
        }
        other => panic!("{CASE}: a deleted target is gone, got {other:?}"),
    }
    match store.delete_target(spare.id).await {
        Err(StoreError::NotFound { entity, .. }) => assert_eq!(entity, "target", "{CASE}"),
        other => panic!("{CASE}: a second delete is NotFound, got {other:?}"),
    }
    match store.retire_target(spare.id, spare.updated_at).await {
        Err(StoreError::NotFound { entity, .. }) => assert_eq!(entity, "target", "{CASE}"),
        other => panic!("{CASE}: a retire of a gone target is NotFound, got {other:?}"),
    }

    let local = store.target(seed::LOCAL_TARGET_ID).await.expect(CASE);
    constraint_exactly(
        CASE,
        store
            .retire_target(seed::LOCAL_TARGET_ID, local.updated_at)
            .await,
        &target_built_in(),
        "a retire of the local target",
    );
    constraint_exactly(
        CASE,
        store.delete_target(seed::LOCAL_TARGET_ID).await,
        &target_built_in(),
        "a delete of the local target",
    );
    assert_eq!(
        store.targets().await.expect(CASE),
        listed,
        "{CASE}: the local target's refusals write nothing"
    );
}

/// MOD-130 M1 T4 (D14, P9): after a retire, every writer that names a target as a value refuses
/// it with `target_retired` and writes nothing: both level setters, the Settings default, an
/// item mint (spending no key number) and edit, and `attach_child_box`.
pub(super) async fn a_retired_target_is_refused_everywhere<S: WriteStore>(store: &S) {
    const CASE: &str = "a_retired_target_is_refused_everywhere";
    let machine = fixture_box_row(store, CASE).await;
    let created = store
        .create_target(new_target("old docker", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    let retired = applied(
        CASE,
        store
            .retire_target(created.id, created.updated_at)
            .await
            .expect(CASE),
    );
    let refusal = target_retired("old docker");

    let project = project_now(CASE, store, ids::PROJECT_HTUI).await;
    constraint_exactly(
        CASE,
        store
            .set_project_target(project.id, project.updated_at, Some(retired.id))
            .await,
        &refusal,
        "set_project_target",
    );
    assert_eq!(
        project_now(CASE, store, ids::PROJECT_HTUI).await,
        project,
        "{CASE}: set_project_target wrote nothing"
    );

    let graph = store
        .create_step_graph(scoped_graph(
            GraphScope::Project(ids::PROJECT_HTUI),
            "retired flow",
            false,
        ))
        .await
        .expect(CASE);
    constraint_exactly(
        CASE,
        store
            .set_graph_target(graph.id, graph.updated_at, Some(retired.id))
            .await,
        &refusal,
        "set_graph_target",
    );
    assert_eq!(
        body_now(CASE, store, graph.id).await.graph,
        graph,
        "{CASE}: set_graph_target wrote and bumped nothing"
    );

    constraint_exactly(
        CASE,
        store.set_default_target(Some(retired.id), None).await,
        &refusal,
        "set_default_target",
    );
    assert_eq!(
        store.default_target().await.expect(CASE),
        None,
        "{CASE}: set_default_target wrote nothing"
    );

    let item = store
        .mint_item(new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "stays"))
        .await
        .expect(CASE);
    let pinned = NewItem {
        target_id: Some(retired.id),
        ..new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "pinned")
    };
    let pinned_id = pinned.id;
    constraint_exactly(CASE, store.mint_item(pinned).await, &refusal, "mint_item");
    assert_eq!(
        store.item(pinned_id).await.expect(CASE),
        None,
        "{CASE}: mint_item wrote nothing"
    );
    let next = store
        .mint_item(new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "next"))
        .await
        .expect(CASE);
    assert_eq!(
        next.key_number,
        item.key_number + 1,
        "{CASE}: the refused mint spent no key number"
    );
    constraint_exactly(
        CASE,
        store
            .update_item(
                item.id,
                item.version,
                ItemPatch {
                    target_id: Some(Some(retired.id)),
                    author_id: ids::USER,
                    box_id: Some(ids::BOX),
                    reason: EditReason::Edited.as_str().to_owned(),
                    ..ItemPatch::default()
                },
            )
            .await,
        &refusal,
        "update_item",
    );
    assert_eq!(
        store.item(item.id).await.expect(CASE),
        Some(item),
        "{CASE}: update_item wrote nothing"
    );

    let before = store.boxes().await.expect(CASE);
    constraint_exactly(
        CASE,
        store
            .attach_child_box(NewChildBox {
                id: BoxId::new(),
                parent: machine.id,
                hostname: "old-dev".to_owned(),
                target: retired.id,
            })
            .await,
        &refusal,
        "attach_child_box",
    );
    assert_eq!(
        store.boxes().await.expect(CASE),
        before,
        "{CASE}: attach_child_box wrote nothing"
    );
    assert_eq!(
        store.target(retired.id).await.expect(CASE),
        retired,
        "{CASE}: the target is untouched"
    );
}

/// MOD-130 M2 T2 (D7, P7): `create_run` stores `run.target_id` and `run.target_source` as the
/// request names them, and `run` reads both back; a request with no target stores `NULL`/`NULL`.
pub(super) async fn create_run_records_the_target_and_source<S: WriteStore>(store: &S) {
    const CASE: &str = "create_run_records_the_target_and_source";
    let chosen = ResolvedTarget {
        target: seed::LOCAL_TARGET_ID,
        source: TargetSource::Project,
    };
    let targeted = NewRun {
        target: Some(chosen),
        ..new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new())
    };
    let created = store.create_run(targeted).await.expect(CASE);
    assert_eq!(
        (created.target_id, created.target_source),
        (Some(seed::LOCAL_TARGET_ID), Some(TargetSource::Project)),
        "{CASE}: the returned row carries the target and its source"
    );
    let read = run_row(CASE, store, created.id).await;
    assert_eq!(
        (read.target_id, read.target_source),
        (Some(seed::LOCAL_TARGET_ID), Some(TargetSource::Project)),
        "{CASE}: `run` reads both back"
    );
    assert_eq!(
        read, created,
        "{CASE}: `run` answers the row create_run returned"
    );

    let untargeted = store
        .create_run(new_run(ids::PROJECT_AGY, ids::AGY_FEAT_1, Vec::new()))
        .await
        .expect(CASE);
    assert_eq!(
        (untargeted.target_id, untargeted.target_source),
        (None, None),
        "{CASE}: no target is NULL/NULL"
    );
    let read = run_row(CASE, store, untargeted.id).await;
    assert_eq!(
        (read.target_id, read.target_source),
        (None, None),
        "{CASE}: `run` reads NULL/NULL back"
    );
}

/// MOD-130 M2 T2 (P8): `create_run` refuses a target that names no row with
/// `references_no_row("run.target_id", ..)` and a retired one with `target_retired`, writing no
/// run either way.
pub(super) async fn create_run_refuses_an_unknown_or_retired_target<S: WriteStore>(store: &S) {
    const CASE: &str = "create_run_refuses_an_unknown_or_retired_target";
    let before = store.runs(ids::HTUI_ANA_2).await.expect(CASE);

    let unknown = TargetId::new();
    let request = NewRun {
        target: Some(ResolvedTarget {
            target: unknown,
            source: TargetSource::Item,
        }),
        ..new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new())
    };
    let id = request.id;
    constraint_exactly(
        CASE,
        store.create_run(request).await,
        &references_no_row("run.target_id", unknown, "target"),
        "a target that names no row",
    );
    assert!(
        matches!(store.run(id).await, Ok(None)),
        "{CASE}: the unknown target's refusal wrote no run"
    );

    let created = store
        .create_target(new_target("gone docker", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    let retired = applied(
        CASE,
        store
            .retire_target(created.id, created.updated_at)
            .await
            .expect(CASE),
    );
    let request = NewRun {
        target: Some(ResolvedTarget {
            target: retired.id,
            source: TargetSource::Workflow,
        }),
        ..new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new())
    };
    let id = request.id;
    constraint_exactly(
        CASE,
        store.create_run(request).await,
        &target_retired("gone docker"),
        "a retired target",
    );
    assert!(
        matches!(store.run(id).await, Ok(None)),
        "{CASE}: the retired target's refusal wrote no run"
    );
    assert_eq!(
        store.runs(ids::HTUI_ANA_2).await.expect(CASE),
        before,
        "{CASE}: the item's runs are unchanged"
    );
}

/// MOD-130 M4 T1 (D7, P2): `runs` names each run's target and the level that chose it: the
/// target's id, its name through the join, and `run.target_source`, as stored. A run on the
/// local default reads the seeded `local` target with `default`; a run with no target reads
/// `None` for all three; a retired target still names itself.
pub(super) async fn runs_name_their_target_and_source<S: WriteStore>(store: &S) {
    const CASE: &str = "runs_name_their_target_and_source";
    type Triple = (Option<TargetId>, Option<String>, Option<TargetSource>);
    async fn triples<S: ReadStore>(
        store: &S,
        item: ItemId,
    ) -> std::collections::HashMap<RunId, Triple> {
        store
            .runs(item)
            .await
            .expect(CASE)
            .into_iter()
            .map(|run| (run.id, (run.target_id, run.target_name, run.target_source)))
            .collect()
    }

    // A live run holds its item, so each run is cancelled before the next is queued.
    async fn queued_then_cancelled<S: WriteStore>(store: &S, request: NewRun) -> Run {
        let run = store.create_run(request).await.expect(CASE);
        assert!(
            store
                .transition_run(
                    run.id,
                    RunStatus::Queued,
                    RunStatus::Cancelled,
                    seam_clock()
                )
                .await
                .expect(CASE),
            "{CASE}: queued -> cancelled"
        );
        run
    }

    let docker = store
        .create_target(new_target("docker here", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    let on_docker = queued_then_cancelled(
        store,
        NewRun {
            target: Some(ResolvedTarget {
                target: docker.id,
                source: TargetSource::Project,
            }),
            ..new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new())
        },
    )
    .await;
    let on_local = queued_then_cancelled(
        store,
        NewRun {
            target: Some(ResolvedTarget {
                target: seed::LOCAL_TARGET_ID,
                source: TargetSource::Default,
            }),
            ..new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new())
        },
    )
    .await;
    let chat = queued_then_cancelled(
        store,
        new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new()),
    )
    .await;

    let read = triples(store, ids::HTUI_ANA_2).await;
    assert_eq!(
        read.get(&on_docker.id),
        Some(&(
            Some(docker.id),
            Some("docker here".to_owned()),
            Some(TargetSource::Project)
        )),
        "{CASE}: a run on a named target reads its id, name and source"
    );
    assert_eq!(
        read.get(&on_local.id),
        Some(&(
            Some(seed::LOCAL_TARGET_ID),
            Some(seed::LOCAL_TARGET_NAME.to_owned()),
            Some(TargetSource::Default)
        )),
        "{CASE}: a run on the local default reads the seeded target"
    );
    assert_eq!(
        read.get(&chat.id),
        Some(&(None, None, None)),
        "{CASE}: a run with no target reads None for all three"
    );

    let retired = applied(
        CASE,
        store
            .retire_target(docker.id, docker.updated_at)
            .await
            .expect(CASE),
    );
    assert_eq!(
        triples(store, ids::HTUI_ANA_2).await.get(&on_docker.id),
        Some(&(
            Some(retired.id),
            Some("docker here".to_owned()),
            Some(TargetSource::Project)
        )),
        "{CASE}: a retired target still names itself"
    );
}

/// MOD-130 M2 T2 (P9): a target a run names is `target_has_runs` on delete, in both stores.
pub(super) async fn delete_target_refuses_a_target_with_runs<S: WriteStore>(store: &S) {
    const CASE: &str = "delete_target_refuses_a_target_with_runs";
    let used = store
        .create_target(new_target("run docker", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    store
        .create_run(NewRun {
            target: Some(ResolvedTarget {
                target: used.id,
                source: TargetSource::Item,
            }),
            ..new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new())
        })
        .await
        .expect(CASE);
    constraint_exactly(
        CASE,
        store.delete_target(used.id).await,
        &target_has_runs("run docker", 1),
        "a delete of a target a run names",
    );
    assert_eq!(
        store.target(used.id).await.expect(CASE),
        used,
        "{CASE}: the refusal deleted nothing"
    );
}

/// MOD-130 M3 T1 (D8, P6): `create_run` records `executing_box_id`, the box that drives a run
/// whose work runs on another box. A run on a child box of the fixture machine, driven by the
/// machine, reads back both boxes and its summary names the driver's hostname; `None` reads back
/// `None`; a driver that names no box is `Constraint` and writes no run.
pub(super) async fn create_run_records_the_driving_box<S: WriteStore>(store: &S) {
    const CASE: &str = "create_run_records_the_driving_box";
    let machine = fixture_box_row(store, CASE).await;
    let docker = store
        .create_target(new_target("driven docker", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    let child = BoxId::new();
    store
        .attach_child_box(NewChildBox {
            id: child,
            parent: ids::BOX,
            hostname: "driven-child".to_owned(),
            target: docker.id,
        })
        .await
        .expect(CASE);

    let driven = store
        .create_run(NewRun {
            target_box_id: child,
            executing_box_id: Some(ids::BOX),
            target: Some(ResolvedTarget {
                target: docker.id,
                source: TargetSource::Item,
            }),
            ..new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new())
        })
        .await
        .expect(CASE);
    let row = run_row(CASE, store, driven.id).await;
    assert_eq!(
        row.target_box_id, child,
        "{CASE}: the work runs on the child"
    );
    assert_eq!(
        row.executing_box_id,
        Some(ids::BOX),
        "{CASE}: the machine drives it"
    );
    assert_eq!(row.driver(), ids::BOX, "{CASE}: the driver is the machine");
    assert_eq!(row.status, RunStatus::Queued, "{CASE}: still queued");
    let summary = store
        .runs(ids::HTUI_ANA_2)
        .await
        .expect(CASE)
        .into_iter()
        .find(|summary| summary.id == driven.id)
        .unwrap_or_else(|| panic!("{CASE}: the driven run is listed"));
    assert_eq!(
        summary.box_hostname, machine.hostname,
        "{CASE}: the summary names the driving box"
    );

    let local_item = mint_tagged(CASE, store, "Driven by its target", &[]).await;
    let local = store
        .create_run(new_run(ids::PROJECT_HTUI, local_item, Vec::new()))
        .await
        .expect(CASE);
    let row = run_row(CASE, store, local.id).await;
    assert_eq!(
        row.executing_box_id, None,
        "{CASE}: None = the target box drives"
    );
    assert_eq!(row.driver(), ids::BOX, "{CASE}");

    let phantom_item = mint_tagged(CASE, store, "Driven by no box", &[]).await;
    let before = store.runs(phantom_item).await.expect(CASE);
    let request = NewRun {
        executing_box_id: Some(BoxId::new()),
        ..new_run(ids::PROJECT_HTUI, phantom_item, Vec::new())
    };
    let id = request.id;
    let refused = store.create_run(request).await;
    assert!(
        matches!(refused, Err(StoreError::Constraint(_))),
        "{CASE}: a driver that names no box is Constraint, got {refused:?}"
    );
    assert!(
        matches!(store.run(id).await, Ok(None)),
        "{CASE}: the refusal wrote no run"
    );
    assert_eq!(
        store.runs(phantom_item).await.expect(CASE),
        before,
        "{CASE}: the item's runs are unchanged"
    );
}

/// A docker target named `name` and a child box of the fixture machine bound to it (MOD-130 M3
/// T2): a box whose work is driven from another box.
pub(super) async fn driven_child_box<S: WriteStore>(
    case: &str,
    store: &S,
    name: &str,
) -> (BoxId, TargetId) {
    let docker = store
        .create_target(new_target(name, TargetKind::Docker, json!({})))
        .await
        .expect(case);
    let child = BoxId::new();
    store
        .attach_child_box(NewChildBox {
            id: child,
            parent: ids::BOX,
            hostname: format!("{name}-box"),
            target: docker.id,
        })
        .await
        .expect(case);
    (child, docker.id)
}

/// A queued run of `item` whose work runs on `on` (bound to `target`) and which `driver` drives;
/// `None` = `on` drives it (MOD-130 M3 T2, D8).
pub(super) async fn run_on_box<S: WriteStore>(
    case: &str,
    store: &S,
    item: ItemId,
    scope: Vec<RepoId>,
    (on, target): (BoxId, TargetId),
    driver: Option<BoxId>,
) -> RunId {
    store
        .create_run(NewRun {
            target_box_id: on,
            executing_box_id: driver,
            target: Some(ResolvedTarget {
                target,
                source: TargetSource::Item,
            }),
            ..new_run(ids::PROJECT_HTUI, item, scope)
        })
        .await
        .expect(case)
        .id
}

/// MOD-130 M3 T2 (D8, P4, P9): a run is claimable by the box that drives it,
/// `COALESCE(executing_box_id, target_box_id)`, and by no other. A child-box run driven by the
/// machine is not the child's to claim, and once the machine admits it the run is `running` on
/// the machine with its work still on the child. A run with no driver (MOD-43's shape: another
/// box's work, `executing_box_id = None`; a sibling box stands in for another machine, which the
/// conformance suite has no writer for) is that box's alone, as an enrolled worker's run is.
pub(super) async fn claim_run_keys_on_the_driving_box<S: WriteStore>(store: &S) {
    const CASE: &str = "claim_run_keys_on_the_driving_box";
    let owner = Uuid::now_v7();
    let at = seam_clock();

    let child = driven_child_box(CASE, store, "keyed child").await;
    let driven = run_on_box(
        CASE,
        store,
        ids::HTUI_ANA_2,
        Vec::new(),
        child,
        Some(ids::BOX),
    )
    .await;
    let queued = run_row(CASE, store, driven).await;
    assert_eq!(
        store
            .claim_run(driven, child.0, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::NotClaimable,
        "{CASE}: the child is the run's target box but not its driver"
    );
    assert_eq!(
        run_row(CASE, store, driven).await,
        queued,
        "{CASE}: the refused claim wrote nothing"
    );
    assert_eq!(
        store
            .claim_run(driven, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the driving machine claims it"
    );
    let running = run_row(CASE, store, driven).await;
    assert_eq!(running.status, RunStatus::Running, "{CASE}: now running");
    assert_eq!(
        running.executing_box_id,
        Some(ids::BOX),
        "{CASE}: executing on the driver"
    );
    assert_eq!(
        running.lease_box_id,
        Some(ids::BOX),
        "{CASE}: leased by the driver"
    );
    assert_eq!(
        running.target_box_id, child.0,
        "{CASE}: the work still runs on the child"
    );

    let other = driven_child_box(CASE, store, "keyed other").await;
    let elsewhere = run_on_box(CASE, store, ids::HTUI_CLEAN_1, Vec::new(), other, None).await;
    let queued = run_row(CASE, store, elsewhere).await;
    assert_eq!(
        store
            .claim_run(elsewhere, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::NotClaimable,
        "{CASE}: a run with no driver is its target box's, not this machine's"
    );
    assert_eq!(
        run_row(CASE, store, elsewhere).await,
        queued,
        "{CASE}: and that refusal wrote nothing"
    );
    assert_eq!(
        store
            .claim_run(elsewhere, other.0, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: its target box claims it (the enrolled-worker rule, P9)"
    );
    let running = run_row(CASE, store, elsewhere).await;
    assert_eq!(running.status, RunStatus::Running, "{CASE}");
    assert_eq!(running.executing_box_id, Some(other.0), "{CASE}");
    assert_eq!(running.lease_box_id, Some(other.0), "{CASE}");
}

/// MOD-130 M3 T2 (D9, P4): `R-ORCH-10` at claim reads the tags of the box the work runs on, the
/// run's `target_box_id`, not the driver's. A child that declares `gpu` admits a `gpu` item's run
/// the machine drives though the machine lacks `gpu`; a `vulkan` item's run on the same child is
/// refused for `vulkan` though the machine declares it, failing the run and blocking the item.
pub(super) async fn claim_run_checks_tags_on_the_box_the_work_runs_on<S: WriteStore>(store: &S) {
    const CASE: &str = "claim_run_checks_tags_on_the_box_the_work_runs_on";
    let owner = Uuid::now_v7();
    let at = seam_clock();

    let child = driven_child_box(CASE, store, "tagged child").await;
    let machine = fixture_box_row(store, CASE).await;
    for tag in ["gpu", "vulkan"] {
        assert!(
            !machine.probed_tags.iter().any(|probed| probed == tag),
            "{CASE}: the fixture machine has not probed `{tag}`"
        );
    }
    applied(
        CASE,
        store
            .edit_box(
                ids::BOX,
                machine.edit_version,
                BoxEdit {
                    declared_tags: Some(tags(&["vulkan"])),
                    quirks: None,
                    executor: None,
                },
            )
            .await
            .expect(CASE),
    );
    applied(
        CASE,
        store
            .edit_box(
                child.0,
                0,
                BoxEdit {
                    declared_tags: Some(tags(&["gpu"])),
                    quirks: None,
                    executor: None,
                },
            )
            .await
            .expect(CASE),
    );

    let gpu_item = mint_tagged(CASE, store, "Needs a gpu", &["gpu"]).await;
    let gpu = run_on_box(CASE, store, gpu_item, Vec::new(), child, Some(ids::BOX)).await;
    assert_eq!(
        store
            .claim_run(gpu, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the child declares `gpu`; the machine's lack of it does not matter"
    );

    let vulkan_item = mint_tagged(CASE, store, "Needs vulkan", &["vulkan"]).await;
    let vulkan = run_on_box(CASE, store, vulkan_item, Vec::new(), child, Some(ids::BOX)).await;
    let missing = tags(&["vulkan"]);
    assert_eq!(
        store
            .claim_run(vulkan, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::MissingTags {
            missing: missing.clone()
        },
        "{CASE}: the child lacks `vulkan`; the machine's having it does not matter"
    );
    let failed = run_row(CASE, store, vulkan).await;
    assert_eq!(failed.status, RunStatus::Failed, "{CASE}: the run failed");
    assert_eq!(
        failed.failure,
        Some(missing_tags_failure(&missing)),
        "{CASE}: with the one sentence"
    );
    assert_eq!(
        failed.executing_box_id,
        Some(ids::BOX),
        "{CASE}: its driver is still recorded"
    );
    assert_eq!(failed.lease_box_id, None, "{CASE}: and no lease was taken");
    assert_eq!(
        item_row(CASE, store, vulkan_item).await.status,
        Status::Blocked,
        "{CASE}: the item is blocked"
    );
}

/// MOD-130 M3 T2 (D9, P4): a child-box run takes its driver's slot and meets its driver's
/// overlap set. While it is still `queued` it already names its driver (D8) yet holds neither:
/// a local run sharing its repo takes the machine's one free slot. With the machine's limit at
/// one and a local run running, the machine's claim of a child-box run is `SlotFull`; once
/// admitted, the child-box run holds its repo against a local run of the machine.
pub(super) async fn claim_run_counts_a_child_box_run_on_the_driver<S: WriteStore>(store: &S) {
    const CASE: &str = "claim_run_counts_a_child_box_run_on_the_driver";
    let owner = Uuid::now_v7();
    let at = seam_clock();
    let limit = async |value: u32| {
        let version = fixture_box_row(store, CASE).await.edit_version;
        applied(
            CASE,
            store
                .set_queue_setting(
                    QueueTarget::Box(ids::BOX),
                    QueueSetting::MaxConcurrentItems,
                    json!(value),
                    QueueToken::EditVersion(version),
                )
                .await
                .expect(CASE),
        );
    };
    limit(1).await;

    let repo = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", true))
        .await
        .expect(CASE)
        .id;
    let child = driven_child_box(CASE, store, "counted child").await;
    let driven = run_on_box(
        CASE,
        store,
        ids::HTUI_CLEAN_1,
        vec![repo],
        child,
        Some(ids::BOX),
    )
    .await;
    let queued = run_row(CASE, store, driven).await;
    assert_eq!(queued.status, RunStatus::Queued, "{CASE}: queued");
    assert_eq!(
        queued.executing_box_id,
        Some(ids::BOX),
        "{CASE}: a queued child-box run already names its driver (D8)"
    );

    // Its `executing_box_id` is the machine's, so a slot or overlap set that read that column
    // without the status would count it here and refuse the probe.
    let probe_item = mint_tagged(CASE, store, "Shares the queued run's repo", &[]).await;
    let probe = store
        .create_run(new_run(ids::PROJECT_HTUI, probe_item, vec![repo]))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(probe, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: a queued child-box run holds neither its driver's one slot nor its repo"
    );
    assert!(
        store
            .transition_run(probe, RunStatus::Running, RunStatus::Done, at)
            .await
            .expect(CASE),
        "{CASE}: the probe finishes, freeing the slot and the repo"
    );

    let local = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(local, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: a local run takes the machine's one slot"
    );

    assert_eq!(
        store
            .claim_run(driven, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::SlotFull {
            running: 1,
            limit: 1
        },
        "{CASE}: the child-box run is counted against its driver's slot"
    );
    assert_eq!(
        run_row(CASE, store, driven).await.status,
        RunStatus::Queued,
        "{CASE}: and stays queued"
    );

    assert!(
        store
            .transition_run(local, RunStatus::Running, RunStatus::AwaitingApproval, at)
            .await
            .expect(CASE),
        "{CASE}: the local run parks, freeing the slot"
    );
    assert_eq!(
        store
            .claim_run(driven, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the child-box run takes the freed slot"
    );

    limit(2).await;
    let rival_item = mint_tagged(CASE, store, "Same repo", &[]).await;
    let rival = store
        .create_run(new_run(ids::PROJECT_HTUI, rival_item, vec![repo]))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(rival, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Overlaps {
            with: driven,
            rule: OverlapRule::NotIsolated
        },
        "{CASE}: the child-box run holds its repo in its driver's overlap set"
    );
    assert_eq!(
        run_row(CASE, store, rival).await.status,
        RunStatus::Queued,
        "{CASE}: and the refused local run stays queued"
    );
}
