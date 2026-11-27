//! MOD-147 M1 and M2 workspace scope.

use super::*;

// ------------------------------------------------------------------------------------------------
// MOD-147 M1: the workspace scope row and owner documents (plan D1-D9, amendments A1, A2)
// ------------------------------------------------------------------------------------------------

/// MOD-147: an owner-document request with a fresh id, by the fixture user; the version is the
/// store's to allocate.
pub(super) fn new_owner_document(project: ProjectId, kind: &str) -> NewOwnerDocument {
    NewOwnerDocument {
        id: DocumentId::new(),
        project_id: project,
        kind: kind.to_owned(),
        title: format!("{kind} of {project}"),
        body: format!("The {kind}."),
        created_by: ids::USER,
        created_at: seam_clock(),
    }
}

/// MOD-147 A1: what a fresh workspace's scope row adds to the workspace's delete reach — the `WS`
/// seed: one kind, one graph, two phases, ten templates (its two edges have no field).
pub(super) fn scope_seed_reach() -> DeleteReach {
    DeleteReach {
        item_kinds: 1,
        step_graphs: 1,
        phases: 2,
        prompt_templates: 10,
        ..DeleteReach::default()
    }
}

/// MOD-147 D1: the workspace's scope row, or a panic naming the case.
pub(super) async fn scope_of<S: ReadStore>(
    case: &str,
    store: &S,
    workspace: WorkspaceId,
) -> ProjectId {
    store
        .scope_project(workspace)
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: workspace `{workspace}` has a scope row"))
}

/// A `project` row that has to exist, or a panic naming the case.
pub(super) async fn project_of<S: ReadStore>(case: &str, store: &S, project: ProjectId) -> Project {
    store
        .project(project)
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: project `{project}` exists"))
}

/// `delete_reach(Project(htui)).documents`, or a panic naming the case.
pub(super) async fn htui_documents_reach<S: WriteStore>(case: &str, store: &S) -> u64 {
    store
        .delete_reach(DeleteTarget::Project(ids::PROJECT_HTUI))
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: htui has a reach"))
        .documents
}

/// MOD-147 D5: the scope row's one kind, `WS`, or a panic naming the case.
pub(super) async fn ws_kind_of<S: WriteStore>(
    case: &str,
    store: &S,
    scope: ProjectId,
) -> ItemKindId {
    let kinds = store.item_kinds(scope).await.expect(case);
    assert_eq!(kinds.len(), 1, "{case}: a scope row has one kind");
    kinds[0].id
}

/// MOD-147 D7: `create_workspace` writes the scope row in the same transaction — `@<slug>`, type
/// `workspace`, owned by the workspace, named after it, `{}` settings, no secret. A refused
/// create writes no second one.
pub(super) async fn create_workspace_creates_its_scope_row<S: WriteStore>(store: &S) {
    const CASE: &str = "create_workspace_creates_its_scope_row";
    let workspace = store
        .create_workspace(new_workspace("scoped"))
        .await
        .expect(CASE);
    let scope = scope_of(CASE, store, workspace.id).await;
    let row = project_of(CASE, store, scope).await;
    assert_eq!(
        (
            row.slug.as_str(),
            row.project_type.as_str(),
            row.owner_workspace_id,
            row.name.as_str(),
            row.description.as_str(),
        ),
        (
            "@scoped",
            seed::SCOPE_ROW_TYPE,
            Some(workspace.id),
            workspace.name.as_str(),
            "",
        ),
        "{CASE}: the scope row's columns"
    );
    assert_eq!(row.settings, json!({}), "{CASE}: settings start empty");
    assert_eq!(
        (row.secret_provider, row.secret_scope),
        (None, None),
        "{CASE}: no secret binding"
    );
    assert_eq!(row.created_by, workspace.created_by, "{CASE}: the creator");

    let again = store.create_workspace(new_workspace("scoped")).await;
    assert!(
        matches!(again, Err(StoreError::Constraint(_))),
        "{CASE}: a taken slug is refused, got {again:?}"
    );
    let mut ghost = new_workspace("ghost");
    ghost.created_by = UserId::new();
    let ghost_id = ghost.id;
    let refused = store.create_workspace(ghost).await;
    assert!(
        matches!(refused, Err(StoreError::Constraint(_))),
        "{CASE}: an unknown creator is refused, got {refused:?}"
    );
    assert_eq!(
        store.workspace(ghost_id).await.expect(CASE),
        None,
        "{CASE}: a refused create writes no workspace"
    );
    assert_eq!(
        store.scope_project(ghost_id).await.expect(CASE),
        None,
        "{CASE}: a refused create writes no scope row"
    );
    assert_eq!(
        store.scope_project(workspace.id).await.expect(CASE),
        Some(scope),
        "{CASE}: the first workspace keeps its one scope row"
    );
}

/// MOD-147 D1: the scope row joins no workspace, so no membership read lists it and a workspace's
/// item listing never shows its scope row's items. The two inherent listers (`workspaces`,
/// `projects`) are not on `WriteStore`; each store pins them itself (blueprint V3).
pub(super) async fn scope_row_is_in_no_listing<S: WriteStore>(store: &S) {
    const CASE: &str = "scope_row_is_in_no_listing";
    let members = |links: Vec<WorkspaceProject>| -> Vec<ProjectId> {
        links.into_iter().map(|link| link.project_id).collect()
    };
    assert_eq!(
        members(
            store
                .workspace_projects(ids::WORKSPACE_PLATFORM)
                .await
                .expect(CASE)
        ),
        [ids::PROJECT_HTUI, ids::PROJECT_AGY],
        "{CASE}: Platform's members, not its scope row"
    );
    let fresh = store
        .create_workspace(new_workspace("lonely"))
        .await
        .expect(CASE);
    assert!(
        store
            .workspace_projects(fresh.id)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: a fresh workspace has no member, its scope row included"
    );

    let minted = store
        .mint_item(new_item(
            ids::PROJECT_SCOPE_PLATFORM,
            ids::KIND_SCOPE_PLATFORM_WS,
            "spans the platform",
        ))
        .await
        .expect(CASE);
    let listed = store
        .items(&platform_scope(), &ItemFilter::default())
        .await
        .expect(CASE);
    assert!(
        !listed.is_empty(),
        "{CASE}: control: the Platform scope lists items"
    );
    assert!(
        listed
            .iter()
            .all(|item| item.project_id != ids::PROJECT_SCOPE_PLATFORM && item.id != minted.id),
        "{CASE}: the members' listing holds no item of the scope row"
    );
}

/// MOD-147 D1, D9: `scope_project` names each fixture workspace's scope row and nothing for an
/// unknown workspace; `owner_workspace_id` is set on a scope row only.
pub(super) async fn scope_project_names_the_scope_row<S: WriteStore>(store: &S) {
    const CASE: &str = "scope_project_names_the_scope_row";
    assert_eq!(
        store
            .scope_project(ids::WORKSPACE_PLATFORM)
            .await
            .expect(CASE),
        Some(ids::PROJECT_SCOPE_PLATFORM),
        "{CASE}: Platform"
    );
    assert_eq!(
        store
            .scope_project(ids::WORKSPACE_GRAPHICS)
            .await
            .expect(CASE),
        Some(ids::PROJECT_SCOPE_GRAPHICS),
        "{CASE}: Graphics"
    );
    assert_eq!(
        store.scope_project(WorkspaceId::new()).await.expect(CASE),
        None,
        "{CASE}: an unknown workspace has none"
    );
    assert_eq!(
        project_of(CASE, store, ids::PROJECT_SCOPE_PLATFORM)
            .await
            .owner_workspace_id,
        Some(ids::WORKSPACE_PLATFORM),
        "{CASE}: the scope row names its owner"
    );
    assert_eq!(
        project_of(CASE, store, ids::PROJECT_HTUI)
            .await
            .owner_workspace_id,
        None,
        "{CASE}: a user project has no owner"
    );
}

/// MOD-147 D4: `upsert_workspace_project` refuses a scope row before anything else, so it never
/// joins a workspace — its own or another.
pub(super) async fn scope_row_cannot_join_a_workspace<S: WriteStore>(store: &S) {
    const CASE: &str = "scope_row_cannot_join_a_workspace";
    let refusal = Err(StoreError::Constraint(scope_row_joins_no_workspace(
        "@platform",
    )));
    for workspace in [
        ids::WORKSPACE_GRAPHICS,
        ids::WORKSPACE_PLATFORM,
        WorkspaceId::new(),
    ] {
        assert_eq!(
            store
                .upsert_workspace_project(&WorkspaceProject {
                    workspace_id: workspace,
                    project_id: ids::PROJECT_SCOPE_PLATFORM,
                    position: 9,
                })
                .await,
            refusal,
            "{CASE}: the scope row joins no workspace (`{workspace}`)"
        );
    }
    assert_eq!(
        store
            .workspace_projects(ids::WORKSPACE_GRAPHICS)
            .await
            .expect(CASE)
            .into_iter()
            .map(|link| link.project_id)
            .collect::<Vec<_>>(),
        [ids::PROJECT_VULKAN],
        "{CASE}: nothing joined"
    );
}

/// MOD-147 D3: `@` starts a scope row's slug only. A user project is refused one on create and on
/// a slug patch, in the same words on both stores; a scope row's slug is not patched at all (it
/// follows its workspace), while its other columns are.
pub(super) async fn user_slug_cannot_start_with_at<S: WriteStore>(store: &S) {
    const CASE: &str = "user_slug_cannot_start_with_at";
    let new = new_project("@ops");
    let id = new.id;
    assert_eq!(
        store.create_project(new).await,
        Err(StoreError::Constraint(project_slug_is_reserved("@ops"))),
        "{CASE}: create"
    );
    assert_eq!(
        store.project(id).await.expect(CASE),
        None,
        "{CASE}: the refused create wrote nothing"
    );
    let mut ghost = new_project("@ghost");
    ghost.created_by = UserId::new();
    assert_eq!(
        store.create_project(ghost).await,
        Err(StoreError::Constraint(project_slug_is_reserved("@ghost"))),
        "{CASE}: the slug is judged first"
    );

    let htui = project_of(CASE, store, ids::PROJECT_HTUI).await;
    assert_eq!(
        store
            .update_project(
                ids::PROJECT_HTUI,
                htui.updated_at,
                ProjectPatch {
                    slug: Some("@htui".to_owned()),
                    ..ProjectPatch::default()
                },
            )
            .await,
        Err(StoreError::Constraint(project_slug_is_reserved("@htui"))),
        "{CASE}: a slug patch"
    );
    assert_eq!(
        project_of(CASE, store, ids::PROJECT_HTUI).await,
        htui,
        "{CASE}: the refused patch wrote nothing"
    );

    let scope = project_of(CASE, store, ids::PROJECT_SCOPE_PLATFORM).await;
    let renamed = store
        .update_project(
            ids::PROJECT_SCOPE_PLATFORM,
            scope.updated_at,
            ProjectPatch {
                slug: Some("platform2".to_owned()),
                ..ProjectPatch::default()
            },
        )
        .await;
    assert_eq!(
        renamed,
        Err(StoreError::Constraint(scope_row_slug_is_fixed("@platform"))),
        "{CASE}: a scope row's slug follows its workspace, in the same words on both stores"
    );
    assert_eq!(
        project_of(CASE, store, ids::PROJECT_SCOPE_PLATFORM).await,
        scope,
        "{CASE}: the refused patch wrote nothing"
    );
    let named = applied(
        CASE,
        store
            .update_project(
                ids::PROJECT_SCOPE_PLATFORM,
                scope.updated_at,
                ProjectPatch {
                    description: Some("Cross-project work".to_owned()),
                    ..ProjectPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (named.slug.as_str(), named.description.as_str()),
        ("@platform", "Cross-project work"),
        "{CASE}: a scope row's other columns are editable"
    );
    let titled = applied(
        CASE,
        store
            .update_project(
                ids::PROJECT_SCOPE_PLATFORM,
                named.updated_at,
                ProjectPatch {
                    name: Some("Platform scope".to_owned()),
                    ..ProjectPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            titled.slug.as_str(),
            titled.name.as_str(),
            titled.description.as_str()
        ),
        ("@platform", "Platform scope", "Cross-project work"),
        "{CASE}: a name-only patch on the scope row applies"
    );
}

/// MOD-147 D5: a scope row is seeded with one kind, `WS`, whose project-scoped graph is `plan`
/// (soft gate) then `review` (hard gate) with their default edges, and the ten templates.
pub(super) async fn scope_row_is_seeded_with_the_ws_kind<S: WriteStore>(store: &S) {
    const CASE: &str = "scope_row_is_seeded_with_the_ws_kind";
    let workspace = store
        .create_workspace(new_workspace("seeded"))
        .await
        .expect(CASE);
    let scope = scope_of(CASE, store, workspace.id).await;

    let kinds = store.item_kinds(scope).await.expect(CASE);
    assert_eq!(
        kinds
            .iter()
            .map(|kind| (kind.prefix.as_str(), kind.name.as_str(), kind.position))
            .collect::<Vec<_>>(),
        [("WS", "workspace", 0)],
        "{CASE}: one kind"
    );
    let graphs = store.step_graphs(scope).await.expect(CASE);
    assert_eq!(graphs.len(), 1, "{CASE}: one graph");
    let graph = &graphs[0];
    assert_eq!(
        (graph.name.as_str(), graph.scope),
        ("workspace", GraphScope::Project(scope)),
        "{CASE}: the graph is the scope row's own"
    );
    assert_eq!(
        kinds[0].default_graph_id, graph.id,
        "{CASE}: the kind's default graph"
    );
    let phases = store.phases(graph.id).await.expect(CASE);
    assert_eq!(
        phases
            .iter()
            .map(|phase| (
                phase.name.as_str(),
                phase
                    .input_kinds
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                phase.gate_hard
            ))
            .collect::<Vec<_>>(),
        [("plan", vec![], false), ("review", vec!["plan"], true)],
        "{CASE}: plan then a hard review"
    );
    let edges = store.graph_edges(graph.id).await.expect(CASE);
    assert_eq!(edges.len(), 2, "{CASE}: two default edges");
    assert_eq!(
        edge_shape(&edges),
        edge_shape(&seed::default_edges(&phases, EdgeId::new)),
        "{CASE}: the default edges, in order"
    );
    let reach = store
        .delete_reach(DeleteTarget::Project(scope))
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the scope row has a reach"));
    assert_eq!(
        (
            reach.item_kinds,
            reach.step_graphs,
            reach.phases,
            reach.prompt_templates,
            reach.items,
            reach.workspace_links,
        ),
        (1, 1, 2, 10, 0, 0),
        "{CASE}: the seed, and nothing else"
    );
}

/// MOD-147 D5: the scope row mints `WS` keys under its own counter; a member project's counter
/// does not move.
pub(super) async fn scope_row_mints_ws_keys<S: WriteStore>(store: &S) {
    const CASE: &str = "scope_row_mints_ws_keys";
    let mut minted = Vec::new();
    for title in ["first", "second"] {
        minted.push(
            store
                .mint_item(new_item(
                    ids::PROJECT_SCOPE_PLATFORM,
                    ids::KIND_SCOPE_PLATFORM_WS,
                    title,
                ))
                .await
                .expect(CASE),
        );
    }
    assert_eq!(
        minted
            .iter()
            .map(|item| (item.key.as_str(), item.project_id))
            .collect::<Vec<_>>(),
        [
            ("WS-1", ids::PROJECT_SCOPE_PLATFORM),
            ("WS-2", ids::PROJECT_SCOPE_PLATFORM),
        ],
        "{CASE}: WS keys on the scope row"
    );
    let mut listed: Vec<ItemId> = store
        .items(
            &Scope {
                workspace_id: ids::WORKSPACE_PLATFORM,
                project_ids: vec![ids::PROJECT_SCOPE_PLATFORM],
            },
            &ItemFilter::default(),
        )
        .await
        .expect(CASE)
        .into_iter()
        .map(|item| item.id)
        .collect();
    listed.sort();
    let mut want: Vec<ItemId> = minted.iter().map(|item| item.id).collect();
    want.sort();
    assert_eq!(listed, want, "{CASE}: a scope naming the row lists both");
    let feat = store
        .mint_item(new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "member"))
        .await
        .expect(CASE);
    assert_eq!(feat.key, "FEAT-4", "{CASE}: htui's counter is its own");
}

/// MOD-147 D2: owner documents version per `(owner, kind)`; an unknown owner is `NotFound`, a
/// reused id (owner or item document) is refused, and a project's delete reach counts its owner
/// documents (V7).
pub(super) async fn owner_document_versions_per_owner_and_kind<S: WriteStore>(store: &S) {
    const CASE: &str = "owner_document_versions_per_owner_and_kind";
    let before = htui_documents_reach(CASE, store).await;

    let mut versions = Vec::new();
    for (project, kind) in [
        (ids::PROJECT_HTUI, "overview"),
        (ids::PROJECT_HTUI, "overview"),
        (ids::PROJECT_HTUI, "goals"),
        (ids::PROJECT_SCOPE_PLATFORM, "goals"),
    ] {
        let new = new_owner_document(project, kind);
        let written = store.write_owner_document(new.clone()).await.expect(CASE);
        assert_eq!(
            (
                written.id,
                written.project_id,
                written.kind.as_str(),
                written.title.as_str(),
                written.body.as_str(),
                written.produced_by_step_id,
                written.created_by,
            ),
            (
                new.id,
                project,
                kind,
                new.title.as_str(),
                new.body.as_str(),
                None,
                ids::USER,
            ),
            "{CASE}: the row carries the request"
        );
        versions.push(written.version);
    }
    assert_eq!(versions, [1, 2, 1, 1], "{CASE}: per owner and kind");

    not_found_on(
        CASE,
        store
            .write_owner_document(new_owner_document(ProjectId::new(), "goals"))
            .await,
        "project",
        "an unknown owner",
    );
    for reused in [
        store.owner_documents(ids::PROJECT_HTUI).await.expect(CASE)[0].id,
        ids::DOC_FEAT_1_PLAN_V1,
    ] {
        let mut new = new_owner_document(ids::PROJECT_HTUI, "goals");
        new.id = reused;
        let refused = store.write_owner_document(new).await;
        assert!(
            matches!(refused, Err(StoreError::Constraint(_))),
            "{CASE}: a reused id `{reused}` is refused, got {refused:?}"
        );
    }
    let mut stranger = new_owner_document(ids::PROJECT_HTUI, "goals");
    stranger.created_by = UserId::new();
    let refused = store.write_owner_document(stranger).await;
    assert!(
        matches!(refused, Err(StoreError::Constraint(_))),
        "{CASE}: an unknown author is refused, got {refused:?}"
    );
    assert_eq!(
        htui_documents_reach(CASE, store).await,
        before + 3,
        "{CASE}: htui's reach counts its three owner documents"
    );
}

/// MOD-147 D2: `owner_documents` answers the owner's documents only, `(kind bytes, version)`
/// ordered, never an item document; empty for an unknown project.
pub(super) async fn owner_documents_exclude_item_documents<S: WriteStore>(store: &S) {
    const CASE: &str = "owner_documents_exclude_item_documents";
    let b = store
        .write_owner_document(new_owner_document(ids::PROJECT_HTUI, "b"))
        .await
        .expect(CASE);
    let a = store
        .write_owner_document(new_owner_document(ids::PROJECT_HTUI, "a"))
        .await
        .expect(CASE);
    assert_eq!(
        store.owner_documents(ids::PROJECT_HTUI).await.expect(CASE),
        [a, b],
        "{CASE}: exactly the two, in kind byte order"
    );
    assert!(
        store
            .owner_documents(ids::PROJECT_AGY)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: another project's owner documents are its own"
    );
    assert!(
        store
            .owner_documents(ProjectId::new())
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: an unknown project has none"
    );
}

/// MOD-147 D2, V5: no item-document reader answers an owner document, and an owner document of
/// the item's kind does not move the item's version.
pub(super) async fn item_documents_exclude_owner_documents<S: WriteStore>(store: &S) {
    const CASE: &str = "item_documents_exclude_owner_documents";
    let heads = store.documents(ids::HTUI_FEAT_1).await.expect(CASE);
    let owner = store
        .write_owner_document(new_owner_document(ids::PROJECT_HTUI, "plan"))
        .await
        .expect(CASE);
    assert_eq!(owner.version, 1, "{CASE}: the owner's first plan");
    assert_eq!(
        store.documents(ids::HTUI_FEAT_1).await.expect(CASE),
        heads,
        "{CASE}: the item's documents are unchanged"
    );
    assert_eq!(
        store
            .documents_of_kinds(ids::HTUI_FEAT_1, &["plan".to_owned()])
            .await
            .expect(CASE)
            .into_iter()
            .map(|document| document.id)
            .collect::<Vec<_>>(),
        [ids::DOC_FEAT_1_PLAN_V2],
        "{CASE}: the item's latest plan"
    );
    assert_eq!(
        store.document(owner.id).await.expect(CASE),
        None,
        "{CASE}: `document` answers item documents only"
    );
    let next = store
        .write_document(new_document(ids::HTUI_FEAT_1, "plan", None))
        .await
        .expect(CASE);
    assert_eq!(
        next.version, 3,
        "{CASE}: the item's versions ignore the owner's"
    );
    assert_eq!(
        store.owner_documents(ids::PROJECT_HTUI).await.expect(CASE),
        [owner],
        "{CASE}: and the owner's ignore the item's"
    );
}

/// MOD-147 D7: a workspace's slug or name edit renames its scope row in the same write; a stale
/// edit and a description-only edit leave it alone.
pub(super) async fn workspace_rename_renames_its_scope_row<S: WriteStore>(store: &S) {
    const CASE: &str = "workspace_rename_renames_its_scope_row";
    let workspace = store
        .create_workspace(new_workspace("before"))
        .await
        .expect(CASE);
    let scope = scope_of(CASE, store, workspace.id).await;
    let original = project_of(CASE, store, scope).await;

    let edited = applied(
        CASE,
        store
            .update_workspace(
                workspace.id,
                workspace.updated_at,
                WorkspacePatch {
                    slug: Some("after".to_owned()),
                    name: Some("After".to_owned()),
                    ..WorkspacePatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    let renamed = project_of(CASE, store, scope).await;
    assert_eq!(
        (renamed.slug.as_str(), renamed.name.as_str()),
        ("@after", "After"),
        "{CASE}: the scope row follows"
    );
    assert_ne!(
        renamed.updated_at, original.updated_at,
        "{CASE}: the scope row's token moved"
    );

    stale(
        CASE,
        store
            .update_workspace(
                workspace.id,
                workspace.updated_at,
                WorkspacePatch {
                    slug: Some("stale".to_owned()),
                    ..WorkspacePatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        project_of(CASE, store, scope).await,
        renamed,
        "{CASE}: a stale edit changes nothing"
    );
    applied(
        CASE,
        store
            .update_workspace(
                workspace.id,
                edited.updated_at,
                WorkspacePatch {
                    description: Some("Only the description".to_owned()),
                    ..WorkspacePatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        project_of(CASE, store, scope).await,
        renamed,
        "{CASE}: a description edit leaves the scope row alone"
    );
    assert_eq!(
        store.scope_project(workspace.id).await.expect(CASE),
        Some(scope),
        "{CASE}: the same scope row"
    );
}

/// MOD-147 A1 (R1 M2): a live run of the scope row — `queued`, `running`, `awaiting_approval` or
/// `stopped`, exactly [`RunStatus::is_active`] — refuses the workspace delete, naming the count,
/// and nothing goes; a finished run (`done`, `failed`, `cancelled`) does not refuse, and goes with
/// the workspace, counted. Every status of [`RunStatus::ALL`] is walked, so the case also pins
/// each store's live set (Postgres spells it as a SQL literal) to `is_active`.
pub(super) async fn workspace_delete_refuses_while_a_scope_row_run_is_live<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "workspace_delete_refuses_while_a_scope_row_run_is_live";
    let workspace = store
        .create_workspace(new_workspace("busy"))
        .await
        .expect(CASE);
    let scope = scope_of(CASE, store, workspace.id).await;
    let kind = ws_kind_of(CASE, store, scope).await;
    let item = store
        .mint_item(new_item(scope, kind, "spans the workspace"))
        .await
        .expect(CASE);
    let item_id = item.id;
    let at = seam_clock();
    // One run at a time (an item holds one live run): walk it to `to` from `queued`.
    let run_to = |to: RunStatus| async move {
        let run = store
            .create_run(new_run(scope, item_id, Vec::new()))
            .await
            .unwrap_or_else(|error| panic!("{CASE}: a run to {to} is created: {error}"))
            .id;
        let walk: &[(RunStatus, RunStatus)] = match to {
            RunStatus::Queued | RunStatus::Failed | RunStatus::Cancelled => &[],
            RunStatus::Running | RunStatus::Done => &[(RunStatus::Queued, RunStatus::Running)],
            RunStatus::AwaitingApproval => &[
                (RunStatus::Queued, RunStatus::Running),
                (RunStatus::Running, RunStatus::AwaitingApproval),
            ],
            RunStatus::Stopped => &[
                (RunStatus::Queued, RunStatus::Running),
                (RunStatus::Running, RunStatus::Stopped),
            ],
            RunStatus::Waiting => &[
                (RunStatus::Queued, RunStatus::Running),
                (RunStatus::Running, RunStatus::Waiting),
            ],
        };
        for &(from, next) in walk {
            assert!(
                store.transition_run(run, from, next, at).await.expect(CASE),
                "{CASE}: run {from} -> {next}"
            );
        }
        if to.is_terminal() {
            let failure = matches!(to, RunStatus::Failed).then_some("boom");
            store.finish_run(run, to, failure, at).await.expect(CASE);
        }
        run
    };
    let reach = store
        .delete_reach(DeleteTarget::Workspace(workspace.id))
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the workspace exists"));

    let mut runs = Vec::new();
    for live in RunStatus::ALL
        .iter()
        .copied()
        .filter(|status| status.is_active())
    {
        let run = run_to(live).await;
        runs.push(run);
        assert_eq!(
            store.delete_workspace(workspace.id).await,
            Err(StoreError::Constraint(workspace_has_live_run("busy", 1))),
            "{CASE}: a {live} run refuses"
        );
        assert!(
            store.workspace(workspace.id).await.expect(CASE).is_some(),
            "{CASE}: the workspace is still there under a {live} run"
        );
        assert_eq!(
            store.scope_project(workspace.id).await.expect(CASE),
            Some(scope),
            "{CASE}: and its scope row"
        );
        assert!(
            store.item(item.id).await.expect(CASE).is_some(),
            "{CASE}: and its item"
        );
        assert_eq!(
            store
                .delete_reach(DeleteTarget::Workspace(workspace.id))
                .await
                .expect(CASE)
                .map(|now| (now.items, now.runs)),
            Some((reach.items, runs.len() as u64)),
            "{CASE}: nothing was deleted under a {live} run"
        );
        store
            .finish_run(run, RunStatus::Cancelled, None, at)
            .await
            .expect(CASE);
    }
    // The finished statuses: none of them refuses, so all of them are in place before the one
    // delete that goes through.
    for finished in RunStatus::ALL
        .iter()
        .copied()
        .filter(|status| status.is_terminal())
    {
        runs.push(run_to(finished).await);
    }

    let done = store.delete_workspace(workspace.id).await.expect(CASE);
    assert_eq!(
        (done.items, done.runs),
        (1, runs.len() as u64),
        "{CASE}: the finished runs and their item went with the workspace"
    );
    for run in runs {
        assert!(
            store.run(run).await.expect(CASE).is_none(),
            "{CASE}: run {run} is gone"
        );
    }
}

/// MOD-147 A1: a workspace delete takes its scope row and everything the scope row owns, counted
/// before the act and reported by it (PRD D13).
pub(super) async fn workspace_delete_cascades_its_scope_row_with_counts<S: WriteStore>(store: &S) {
    const CASE: &str = "workspace_delete_cascades_its_scope_row_with_counts";
    let workspace = store
        .create_workspace(new_workspace("full"))
        .await
        .expect(CASE);
    let scope = scope_of(CASE, store, workspace.id).await;
    let kind = ws_kind_of(CASE, store, scope).await;
    let item = store
        .mint_item(new_item(scope, kind, "spans the workspace"))
        .await
        .expect(CASE);
    store
        .write_owner_document(new_owner_document(scope, "goals"))
        .await
        .expect(CASE);

    let reach = store
        .delete_reach(DeleteTarget::Workspace(workspace.id))
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the workspace exists"));
    assert_eq!(
        reach,
        scope_seed_reach()
            + DeleteReach {
                items: 1,
                item_key_counters: 1,
                revisions: 1,
                documents: 1,
                ..DeleteReach::default()
            },
        "{CASE}: the seed, the item with its counter and revision, the owner document"
    );
    assert_eq!(
        store.delete_workspace(workspace.id).await.expect(CASE),
        reach,
        "{CASE}: the report equals the act (PRD D13)"
    );
    assert_eq!(
        store.project(scope).await.expect(CASE),
        None,
        "{CASE}: the scope row is gone"
    );
    assert!(
        store.item(item.id).await.expect(CASE).is_none(),
        "{CASE}: its item is gone"
    );
    assert!(
        store.owner_documents(scope).await.expect(CASE).is_empty(),
        "{CASE}: its owner document is gone"
    );
    assert!(
        store.item_kinds(scope).await.expect(CASE).is_empty()
            && store.step_graphs(scope).await.expect(CASE).is_empty(),
        "{CASE}: its seed is gone"
    );
    assert_eq!(
        store.scope_project(workspace.id).await.expect(CASE),
        None,
        "{CASE}: no scope row is left"
    );
}

/// MOD-147 A2: a scope row is deleted with its workspace and never alone; its reach still answers
/// (read-only).
pub(super) async fn scope_row_cannot_be_deleted_alone<S: WriteStore>(store: &S) {
    const CASE: &str = "scope_row_cannot_be_deleted_alone";
    let reach = store
        .delete_reach(DeleteTarget::Project(ids::PROJECT_SCOPE_PLATFORM))
        .await
        .expect(CASE);
    assert!(reach.is_some(), "{CASE}: the reach answers");
    assert_eq!(
        store.delete_project(ids::PROJECT_SCOPE_PLATFORM).await,
        Err(StoreError::Constraint(
            scope_row_is_deleted_with_its_workspace("@platform")
        )),
        "{CASE}: refused"
    );
    assert!(
        store
            .project(ids::PROJECT_SCOPE_PLATFORM)
            .await
            .expect(CASE)
            .is_some(),
        "{CASE}: the scope row is still there"
    );
    assert_eq!(
        store
            .delete_reach(DeleteTarget::Project(ids::PROJECT_SCOPE_PLATFORM))
            .await
            .expect(CASE),
        reach,
        "{CASE}: nothing was deleted"
    );
    assert_eq!(
        store
            .scope_project(ids::WORKSPACE_PLATFORM)
            .await
            .expect(CASE),
        Some(ids::PROJECT_SCOPE_PLATFORM),
        "{CASE}: Platform keeps its scope row"
    );
}

// ------------------------------------------------------------------------------------------------
// MOD-147 M2 (plan D2-D9): keys and links across a workspace. A qualified key names its project
// by slug; a link reaches the step's workspaces, their scope rows and members; a workspace kind
// keeps off a member's prefix; a scope row uses its workspace's graphs and its runs carry it.
// ------------------------------------------------------------------------------------------------

/// MOD-147: a `WS` item minted on the scope row `scope` under its `WS` kind `kind`.
pub(super) async fn mint_ws<S: WriteStore>(
    case: &str,
    store: &S,
    scope: ProjectId,
    kind: ItemKindId,
) -> Item {
    store
        .mint_item(new_item(scope, kind, "spans the workspace"))
        .await
        .unwrap_or_else(|error| panic!("{case}: a WS item on {scope}: {error}"))
}

/// MOD-147 D2: [`WriteStore::item_by_key`] resolves `slug:KEY` by slug, whatever project it is
/// asked in, and `@workspace:KEY` names the workspace's own item, also when a user project is
/// called like the workspace. An unknown slug, an empty half and a NUL answer `None`.
pub(super) async fn item_by_key_resolves_a_qualified_key<S: WriteStore>(store: &S) {
    const CASE: &str = "item_by_key_resolves_a_qualified_key";
    let ws = mint_ws(
        CASE,
        store,
        ids::PROJECT_SCOPE_PLATFORM,
        ids::KIND_SCOPE_PLATFORM_WS,
    )
    .await;
    let platform = store
        .create_project(new_project("platform"))
        .await
        .expect(CASE);
    let feat = store
        .item_kinds(platform.id)
        .await
        .expect(CASE)
        .into_iter()
        .find(|kind| kind.prefix == "FEAT")
        .unwrap_or_else(|| panic!("{CASE}: a new project is seeded with FEAT"));
    let named = store
        .mint_item(new_item(
            platform.id,
            feat.id,
            "a project named like the workspace",
        ))
        .await
        .expect(CASE);
    assert_eq!(named.key, "FEAT-1", "{CASE}: the new project's first FEAT");

    for (project, key, expected) in [
        (ids::PROJECT_HTUI, "FEAT-1", Some(ids::HTUI_FEAT_1)),
        (ids::PROJECT_AGY, "htui:FEAT-1", Some(ids::HTUI_FEAT_1)),
        (ids::PROJECT_HTUI, "htui:FEAT-1", Some(ids::HTUI_FEAT_1)),
        (ProjectId::new(), "htui:FEAT-1", Some(ids::HTUI_FEAT_1)),
        (ids::PROJECT_HTUI, "@platform:WS-1", Some(ws.id)),
        (ids::PROJECT_HTUI, "platform:FEAT-1", Some(named.id)),
        (ids::PROJECT_HTUI, "@platform:FEAT-1", None),
        (ids::PROJECT_HTUI, "platform:WS-1", None),
        (ids::PROJECT_HTUI, "nope:FEAT-1", None),
        (ids::PROJECT_HTUI, ":FEAT-1", None),
        (ids::PROJECT_HTUI, "htui:", None),
        (ids::PROJECT_HTUI, "htui:FEAT-1\0", None),
        (ids::PROJECT_HTUI, "ht\0ui:FEAT-1", None),
    ] {
        assert_eq!(
            store.item_by_key(project, key).await.expect(CASE),
            expected,
            "{CASE}: `{key}` asked in project {project}"
        );
    }
}

/// MOD-147 D3: a step links its item to its own project, to the scope row of a workspace holding
/// its project and to that workspace's members; a scope-row step reaches its workspace's members.
/// Anything else is refused with [`link_outside_reach`] and writes nothing; `withdraw_link` keeps
/// no reach check.
pub(super) async fn propose_link_reaches_the_workspace_and_its_members<S: WriteStore>(store: &S) {
    const CASE: &str = "propose_link_reaches_the_workspace_and_its_members";
    let ws = mint_ws(
        CASE,
        store,
        ids::PROJECT_SCOPE_PLATFORM,
        ids::KIND_SCOPE_PLATFORM_WS,
    )
    .await;
    let gws = mint_ws(
        CASE,
        store,
        ids::PROJECT_SCOPE_GRAPHICS,
        ids::KIND_SCOPE_GRAPHICS_WS,
    )
    .await;
    let from = ids::AGY_FIX_1;
    let (_, step) = agent_step(CASE, store, ids::PROJECT_AGY, from, None).await;
    let link = |from: ItemId, to: ItemId, kind: LinkKind, step: StepId| ProposeLink {
        from,
        to,
        kind,
        step,
    };

    for (to, kind, what) in [
        (ids::HTUI_FEAT_1, LinkKind::Relates, "a co-member's item"),
        (ws.id, LinkKind::BlockedBy, "the workspace's own item"),
    ] {
        let proposed = store
            .propose_link(StepFence::Unleased, link(from, to, kind, step))
            .await
            .unwrap_or_else(|error| panic!("{CASE}: {what} is reached: {error}"));
        assert_eq!(
            (proposed.to_item_id, proposed.deleted_at),
            (to, None),
            "{CASE}: {what} is linked"
        );
        assert!(
            live_link(CASE, store, from, to, kind).await,
            "{CASE}: {what} is a live edge"
        );
    }
    for (to, what) in [
        (ids::VULKAN_FEAT_1, "another workspace's member"),
        (gws.id, "another workspace's own item"),
    ] {
        constraint_exactly(
            CASE,
            store
                .propose_link(StepFence::Unleased, link(from, to, LinkKind::Relates, step))
                .await,
            &link_outside_reach(to),
            what,
        );
        assert!(
            !live_link(CASE, store, from, to, LinkKind::Relates).await,
            "{CASE}: {what} is not linked"
        );
    }

    let (_, scope_step) = agent_step(CASE, store, ids::PROJECT_SCOPE_PLATFORM, ws.id, None).await;
    store
        .propose_link(
            StepFence::Unleased,
            link(ws.id, ids::HTUI_ANA_2, LinkKind::Relates, scope_step),
        )
        .await
        .unwrap_or_else(|error| panic!("{CASE}: a scope-row step reaches a member: {error}"));
    assert!(
        live_link(CASE, store, ws.id, ids::HTUI_ANA_2, LinkKind::Relates).await,
        "{CASE}: the scope row's link to a member is live"
    );
    constraint_exactly(
        CASE,
        store
            .propose_link(
                StepFence::Unleased,
                link(ws.id, ids::VULKAN_TOOL_1, LinkKind::Relates, scope_step),
            )
            .await,
        &link_outside_reach(ids::VULKAN_TOOL_1),
        "a scope-row step to another workspace's member",
    );

    let withdrawn = store
        .withdraw_link(
            StepFence::Unleased,
            WithdrawLink {
                from,
                to: ids::HTUI_FEAT_1,
                kind: LinkKind::Relates,
                step,
            },
        )
        .await
        .expect(CASE);
    assert!(
        withdrawn.deleted_at.is_some()
            && !live_link(CASE, store, from, ids::HTUI_FEAT_1, LinkKind::Relates).await,
        "{CASE}: the co-member link is tombstoned"
    );
}

/// MOD-147 D5: a scope-row kind may not take a prefix a current member's kind uses, on create and
/// on a prefix-changing update; the sentence names the first member by position (`pb`, though
/// `pa` was created first and sorts first). An invalid prefix and a stale token answer first, the
/// graph after. A member's own kind is never refused, and an update that keeps the prefix is not
/// re-checked.
pub(super) async fn workspace_kind_refuses_a_member_prefix<S: WriteStore>(store: &S) {
    const CASE: &str = "workspace_kind_refuses_a_member_prefix";
    let workspace = store
        .create_workspace(new_workspace("prefixed"))
        .await
        .expect(CASE);
    let scope = scope_of(CASE, store, workspace.id).await;
    let graph = store.step_graphs(scope).await.expect(CASE)[0].id;
    // `pa` comes first by creation and by slug, `pb` by position: only position may pick it.
    let mut members = Vec::new();
    for (position, slug) in [(1, "pa"), (0, "pb")] {
        let project = store.create_project(new_project(slug)).await.expect(CASE);
        store
            .upsert_workspace_project(&WorkspaceProject {
                workspace_id: workspace.id,
                project_id: project.id,
                position,
            })
            .await
            .expect(CASE);
        members.push(project.id);
    }
    let foreign = store
        .create_step_graph(scoped_graph(
            GraphScope::Workspace(ids::WORKSPACE_GRAPHICS),
            "foreign-flow",
            false,
        ))
        .await
        .expect(CASE);
    let kinds_before = store.item_kinds(scope).await.expect(CASE);

    constraint_exactly(
        CASE,
        store
            .create_item_kind(new_item_kind(scope, "FEAT", "feature", graph))
            .await,
        &workspace_prefix_taken("FEAT", "pb"),
        "a member's prefix on the scope row names the first member by position",
    );
    constraint_exactly(
        CASE,
        store
            .create_item_kind(new_item_kind(scope, "feat", "feature", graph))
            .await,
        &invalid_prefix("feat"),
        "an invalid prefix answers first",
    );
    constraint_exactly(
        CASE,
        store
            .create_item_kind(new_item_kind(scope, "FEAT", "feature", foreign.id))
            .await,
        &workspace_prefix_taken("FEAT", "pb"),
        "the prefix answers before the graph",
    );
    assert_eq!(
        store.item_kinds(scope).await.expect(CASE),
        kinds_before,
        "{CASE}: the refusals wrote no kind"
    );

    let epic = store
        .create_item_kind(new_item_kind(scope, "EPIC", "epic", graph))
        .await
        .expect(CASE);
    let member_graph = store.step_graphs(members[0]).await.expect(CASE)[0].id;
    store
        .create_item_kind(new_item_kind(members[0], "EPIC", "epic", member_graph))
        .await
        .unwrap_or_else(|error| panic!("{CASE}: a member's own kind is not refused: {error}"));

    let to_fix = ItemKindPatch {
        prefix: Some("FIX".to_owned()),
        ..ItemKindPatch::default()
    };
    constraint_exactly(
        CASE,
        store
            .update_item_kind(epic.id, epic.updated_at, to_fix.clone())
            .await,
        &workspace_prefix_taken("FIX", "pb"),
        "an update to a member's prefix",
    );
    let unchanged = store
        .item_kinds(scope)
        .await
        .expect(CASE)
        .into_iter()
        .find(|kind| kind.id == epic.id)
        .unwrap_or_else(|| panic!("{CASE}: EPIC is still there"));
    assert_eq!(unchanged, epic, "{CASE}: the refused update left the row");

    let renamed = applied(
        CASE,
        store
            .update_item_kind(
                epic.id,
                epic.updated_at,
                ItemKindPatch {
                    name: Some("saga".to_owned()),
                    ..ItemKindPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (renamed.prefix.as_str(), renamed.name.as_str()),
        ("EPIC", "saga"),
        "{CASE}: a kept prefix is not re-checked, though `pa` shares it"
    );
    stale(
        CASE,
        store
            .update_item_kind(epic.id, epic.updated_at, to_fix)
            .await
            .expect(CASE),
    );
}

/// MOD-147 D7: a scope row may use its own workspace's graphs, listed after its own and before
/// the library's, as a kind's default on create and on update; another workspace's graph stays
/// unusable.
pub(super) async fn scope_row_uses_its_workspace_graphs<S: WriteStore>(store: &S) {
    const CASE: &str = "scope_row_uses_its_workspace_graphs";
    let scope = ids::PROJECT_SCOPE_PLATFORM;
    let ours = store
        .create_step_graph(scoped_graph(
            GraphScope::Workspace(ids::WORKSPACE_PLATFORM),
            "ws-flow",
            false,
        ))
        .await
        .expect(CASE);
    let theirs = store
        .create_step_graph(scoped_graph(
            GraphScope::Workspace(ids::WORKSPACE_GRAPHICS),
            "ws-flow",
            false,
        ))
        .await
        .expect(CASE);

    let own: Vec<StepGraphId> = store
        .step_graphs(scope)
        .await
        .expect(CASE)
        .iter()
        .map(|row| row.id)
        .collect();
    let library: Vec<StepGraphId> = store
        .usable_graphs(ids::PROJECT_VULKAN)
        .await
        .expect(CASE)
        .iter()
        .filter(|row| row.scope == GraphScope::Library)
        .map(|row| row.id)
        .collect();
    let mut expected = own;
    expected.push(ours.id);
    expected.extend(library);
    assert_eq!(
        store
            .usable_graphs(scope)
            .await
            .expect(CASE)
            .iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        expected,
        "{CASE}: the scope row's own, then its workspace's, then the library's"
    );

    store
        .create_item_kind(new_item_kind(scope, "PLAN", "plan", ours.id))
        .await
        .unwrap_or_else(|error| panic!("{CASE}: a kind on the workspace's graph: {error}"));
    let ws_kind = store
        .item_kinds(scope)
        .await
        .expect(CASE)
        .into_iter()
        .find(|kind| kind.id == ids::KIND_SCOPE_PLATFORM_WS)
        .unwrap_or_else(|| panic!("{CASE}: the WS kind"));
    let moved = applied(
        CASE,
        store
            .update_item_kind(
                ws_kind.id,
                ws_kind.updated_at,
                ItemKindPatch {
                    default_graph_id: Some(ours.id),
                    ..ItemKindPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(moved.default_graph_id, ours.id, "{CASE}: WS moved");
    constraint_exactly(
        CASE,
        store
            .update_item_kind(
                ws_kind.id,
                moved.updated_at,
                ItemKindPatch {
                    default_graph_id: Some(theirs.id),
                    ..ItemKindPatch::default()
                },
            )
            .await,
        &graph_not_usable(theirs.id, scope),
        "another workspace's graph",
    );
}

/// MOD-147 D7: a workspace delete does not count its own scope row's kinds and items as holders
/// of its graphs (they cascade with it); a member's kind still holds one.
pub(super) async fn workspace_delete_ignores_its_scope_rows_graph_holders<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "workspace_delete_ignores_its_scope_rows_graph_holders";
    let workspace = store
        .create_workspace(new_workspace("holding"))
        .await
        .expect(CASE);
    let scope = scope_of(CASE, store, workspace.id).await;
    let graph = store
        .create_step_graph(scoped_graph(
            GraphScope::Workspace(workspace.id),
            "held-flow",
            false,
        ))
        .await
        .expect(CASE);
    store
        .create_phase(&new_phase(graph.id, 0, "plan"))
        .await
        .expect(CASE);
    let plan = store
        .create_item_kind(new_item_kind(scope, "PLAN", "plan", graph.id))
        .await
        .expect(CASE);
    let mut item = new_item(scope, plan.id, "on the workspace graph");
    item.step_graph_id = Some(graph.id);
    store.mint_item(item).await.expect(CASE);
    let member = store
        .create_project(new_project("holding-member"))
        .await
        .expect(CASE);
    store
        .upsert_workspace_project(&WorkspaceProject {
            workspace_id: workspace.id,
            project_id: member.id,
            position: 0,
        })
        .await
        .expect(CASE);
    let held = store
        .create_item_kind(new_item_kind(member.id, "MK", "member kind", graph.id))
        .await
        .expect(CASE);

    assert_eq!(
        store.delete_workspace(workspace.id).await,
        Err(StoreError::Constraint(workspace_graph_is_held(
            "held-flow",
            "item_kind MK",
            "holding-member"
        ))),
        "{CASE}: the member's kind holds the graph, the scope row's do not"
    );
    store.delete_item_kind(held.id).await.expect(CASE);
    let reach = store
        .delete_reach(DeleteTarget::Workspace(workspace.id))
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the workspace exists"));
    assert_eq!(
        store.delete_workspace(workspace.id).await.expect(CASE),
        reach,
        "{CASE}: the delete goes through, as counted"
    );
    assert_eq!(
        store.scope_project(workspace.id).await.expect(CASE),
        None,
        "{CASE}: the scope row went with it"
    );
}

/// MOD-147 D8: a run on a scope row carries its workspace: `None` is filled, the owner is kept,
/// any other workspace (known or not) is refused before the foreign key and writes no run. A user
/// project's `None` stays `None`. `queue_item` is inherent, so its twin is a `MemStore` unit test,
/// `queue_item_fills_a_scope_rows_workspace_and_refuses_another`.
pub(super) async fn scope_row_run_carries_its_workspace<S: WriteStore>(store: &S) {
    const CASE: &str = "scope_row_run_carries_its_workspace";
    let scope = ids::PROJECT_SCOPE_PLATFORM;
    let ws1 = mint_ws(CASE, store, scope, ids::KIND_SCOPE_PLATFORM_WS).await;
    let ws2 = mint_ws(CASE, store, scope, ids::KIND_SCOPE_PLATFORM_WS).await;

    let filled = store
        .create_run(new_run(scope, ws1.id, Vec::new()))
        .await
        .expect(CASE);
    assert_eq!(
        filled.workspace_id,
        Some(ids::WORKSPACE_PLATFORM),
        "{CASE}: `None` is filled with the owner"
    );
    assert_eq!(
        store
            .run(filled.id)
            .await
            .expect(CASE)
            .map(|run| run.workspace_id),
        Some(Some(ids::WORKSPACE_PLATFORM)),
        "{CASE}: and stored so"
    );

    for asked in [ids::WORKSPACE_GRAPHICS, WorkspaceId::new()] {
        let mut new = new_run(scope, ws2.id, Vec::new());
        new.workspace_id = Some(asked);
        let id = new.id;
        constraint_exactly(
            CASE,
            store.create_run(new).await,
            &scope_row_run_workspace("@platform", asked),
            "another workspace on a scope-row run",
        );
        assert!(
            store.run(id).await.expect(CASE).is_none(),
            "{CASE}: the refused run was not written"
        );
    }
    let mut own = new_run(scope, ws2.id, Vec::new());
    own.workspace_id = Some(ids::WORKSPACE_PLATFORM);
    assert_eq!(
        store.create_run(own).await.expect(CASE).workspace_id,
        Some(ids::WORKSPACE_PLATFORM),
        "{CASE}: the owner itself is kept"
    );

    let user = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new()))
        .await
        .expect(CASE);
    assert_eq!(
        user.workspace_id, None,
        "{CASE}: a user project's `None` stays"
    );
}

/// MOD-147 D9: under a workspace scope the workspace's own items are in scope, from a member's
/// walk and from a scope-row item's; a project-only walk keeps to its one project.
pub(super) async fn upstream_counts_the_scope_row_in_scope<S: WriteStore>(store: &S) {
    const CASE: &str = "upstream_counts_the_scope_row_in_scope";
    let scope = ids::PROJECT_SCOPE_PLATFORM;
    let ws1 = mint_ws(CASE, store, scope, ids::KIND_SCOPE_PLATFORM_WS).await;
    let ws2 = mint_ws(CASE, store, scope, ids::KIND_SCOPE_PLATFORM_WS).await;
    let blocked_by = |from: ItemId, to: ItemId, step: StepId| ProposeLink {
        from,
        to,
        kind: LinkKind::BlockedBy,
        step,
    };
    let entry = |entries: &[UpstreamEntry], item: ItemId| {
        entries
            .iter()
            .find(|entry| entry.item_id == item)
            .cloned()
            .unwrap_or_else(|| panic!("{CASE}: {item} is upstream"))
    };

    let (_, step) = agent_step(CASE, store, ids::PROJECT_AGY, ids::AGY_FIX_1, None).await;
    store
        .propose_link(
            StepFence::Unleased,
            blocked_by(ids::AGY_FIX_1, ws1.id, step),
        )
        .await
        .expect(CASE);
    let platform = PromptScope {
        workspace: Some(ids::WORKSPACE_PLATFORM),
        project: ids::PROJECT_AGY,
    };
    let wide = store
        .upstream_summaries(ids::AGY_FIX_1, 1, &platform)
        .await
        .expect(CASE);
    let seen = entry(&wide, ws1.id);
    assert_eq!(
        (seen.qualified_key.as_str(), seen.depth, seen.in_scope),
        ("@platform:WS-1", 1, true),
        "{CASE}: a member's walk sees the workspace's item in scope"
    );
    let narrow = store
        .upstream_summaries(
            ids::AGY_FIX_1,
            1,
            &PromptScope::project_only(ids::PROJECT_AGY),
        )
        .await
        .expect(CASE);
    assert!(
        !entry(&narrow, ws1.id).in_scope,
        "{CASE}: a project-only walk does not"
    );

    let (_, scope_step) = agent_step(CASE, store, scope, ws1.id, None).await;
    for to in [ws2.id, ids::HTUI_ANA_1] {
        store
            .propose_link(StepFence::Unleased, blocked_by(ws1.id, to, scope_step))
            .await
            .expect(CASE);
    }
    let wide = store
        .upstream_summaries(
            ws1.id,
            1,
            &PromptScope {
                workspace: Some(ids::WORKSPACE_PLATFORM),
                project: scope,
            },
        )
        .await
        .expect(CASE);
    let (own, member) = (entry(&wide, ws2.id), entry(&wide, ids::HTUI_ANA_1));
    assert!(
        own.in_scope && member.in_scope && member.summary.is_some(),
        "{CASE}: a scope-row walk sees its own project and the members, got {wide:?}"
    );
    let narrow = store
        .upstream_summaries(ws1.id, 1, &PromptScope::project_only(scope))
        .await
        .expect(CASE);
    assert!(
        entry(&narrow, ws2.id).in_scope && !entry(&narrow, ids::HTUI_ANA_1).in_scope,
        "{CASE}: a project-only scope-row walk keeps to the scope row, got {narrow:?}"
    );
}
