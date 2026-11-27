//! MOD-15 M1: the hierarchy.

use super::*;

// ------------------------------------------------------------------------------------------------
// MOD-15 milestone 1: the hierarchy, one case per entity group (plan D12)
// ------------------------------------------------------------------------------------------------

/// The row a compare-and-set applied, or a panic naming the case.
///
/// `Stale` is a legitimate answer of every edit, so unwrapping it inline in twelve cases would
/// spell the same four lines twelve times and lose the case name from the message.
pub(super) fn applied<T: core::fmt::Debug>(case: &str, outcome: CasOutcome<T>) -> T {
    match outcome {
        CasOutcome::Applied(row) => row,
        CasOutcome::Stale(row) => panic!("{case}: expected Applied, got Stale({row:?})"),
    }
}

/// The row a spent token found, or a panic naming the case. The mirror of [`applied`].
pub(super) fn stale<T: core::fmt::Debug>(case: &str, outcome: CasOutcome<T>) -> T {
    match outcome {
        CasOutcome::Stale(row) => row,
        CasOutcome::Applied(row) => panic!("{case}: expected Stale, got Applied({row:?})"),
    }
}

/// A workspace request with a fresh id, authored by the fixture user.
pub(super) fn new_workspace(slug: &str) -> NewWorkspace {
    NewWorkspace {
        id: WorkspaceId::new(),
        slug: slug.to_owned(),
        name: slug.to_uppercase(),
        description: String::new(),
        created_by: ids::USER,
    }
}

/// A project request with a fresh id, authored by the fixture user.
pub(super) fn new_project(slug: &str) -> NewProject {
    NewProject {
        id: ProjectId::new(),
        slug: slug.to_owned(),
        name: slug.to_uppercase(),
        description: String::new(),
        created_by: ids::USER,
    }
}

/// A repo request with a fresh id, in the project the caller names.
pub(super) fn new_repo(project: ProjectId, name: &str, is_primary: bool) -> NewRepo {
    NewRepo {
        id: RepoId::new(),
        project_id: project,
        name: name.to_owned(),
        remote_url: Some(format!("git@example.invalid:{name}.git")),
        default_branch: Some("main".to_owned()),
        is_primary,
        vcs: Vcs::Git,
    }
}

/// A kind request with a fresh id; `graph` is what the D11 cross-project rule is checked against.
pub(super) fn new_item_kind(
    project: ProjectId,
    prefix: &str,
    name: &str,
    graph: StepGraphId,
) -> NewItemKind {
    NewItemKind {
        id: ItemKindId::new(),
        project_id: project,
        prefix: prefix.to_owned(),
        name: name.to_owned(),
        description: String::new(),
        default_graph_id: graph,
        position: 9,
    }
}

/// A whole phase row, the shape [`WriteStore::create_phase`] takes (D10). `updated_at` is the
/// caller's only because the struct has the column; the store's clock overwrites it.
pub(super) fn new_phase(graph: StepGraphId, position: i32, name: &str) -> StepGraphPhase {
    StepGraphPhase {
        id: PhaseId::new(),
        graph_id: graph,
        position,
        name: name.to_owned(),
        fan_out: 1,
        gate: Gate::Always,
        gate_hard: false,
        retry_limit: 1,
        input_kinds: Vec::new(),
        output_kind: name.to_owned(),
        isolation: None,
        command_queue: CommandQueue::FanOutOnly,
        verify_command: None,
        template_name: name.to_owned(),
        template_version: None,
        token_budget: None,
        persona_id: None,
        split: Split::None,
        palette: false,
        plan_scope: None,
        planner_persona_id: None,
        planner_agent_id: None,
        planner_model: None,
        integrate_persona_id: None,
        integrate_agent_id: None,
        integrate_model: None,
        max_parts: None,
        deadline_seconds: None,
        judge_agent_id: None,
        judge_model: None,
        subgraph_graph_id: None,
        subgraph_source: None,
        updated_at: Utc::now(),
        needs_repo: false,
    }
}

/// `project.settings` as an object, or a panic: every fixture project seeds a JSON object and the
/// key-level merge of D7 is only defined over one.
pub(super) fn settings_map(case: &str, settings: &Value) -> serde_json::Map<String, Value> {
    settings
        .as_object()
        .unwrap_or_else(|| panic!("{case}: project.settings is a JSON object, got {settings}"))
        .clone()
}

/// D3 on the smallest table: a create, a slug collision, a read-back, one `Applied` and one
/// `Stale` carrying the current row. `updated_at` is advanced by the store, never by the case.
pub(super) async fn workspace_round_trip_and_cas<S: WriteStore>(store: &S) {
    const CASE: &str = "workspace_round_trip_and_cas";
    let created = store
        .create_workspace(new_workspace("ops"))
        .await
        .expect(CASE);
    assert_eq!(created.slug, "ops", "{CASE}: the request's slug is stored");

    let duplicate = store.create_workspace(new_workspace("ops")).await;
    assert!(
        matches!(duplicate, Err(StoreError::Constraint(_))),
        "{CASE}: a duplicate slug is Constraint, got {duplicate:?}"
    );

    assert_eq!(
        store.workspace(created.id).await.expect(CASE).as_ref(),
        Some(&created),
        "{CASE}: the read-back is the row the create returned"
    );
    assert!(
        store
            .workspace(WorkspaceId::new())
            .await
            .expect(CASE)
            .is_none(),
        "{CASE}: an id nothing has is None, not a default row"
    );

    let patch = WorkspacePatch {
        name: Some("Operations".to_owned()),
        ..WorkspacePatch::default()
    };
    let edited = applied(
        CASE,
        store
            .update_workspace(created.id, created.updated_at, patch.clone())
            .await
            .expect(CASE),
    );
    assert_eq!(edited.name, "Operations", "{CASE}: the patch applied");
    assert!(
        edited.updated_at > created.updated_at,
        "{CASE}: the store's clock advances the token, the caller never does"
    );

    let current = stale(
        CASE,
        store
            .update_workspace(created.id, created.updated_at, patch)
            .await
            .expect(CASE),
    );
    assert_eq!(
        current, edited,
        "{CASE}: Stale carries the row as it is now, so the editor can reload"
    );

    let unknown = store
        .update_workspace(
            WorkspaceId::new(),
            edited.updated_at,
            WorkspacePatch::default(),
        )
        .await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "workspace",
                ..
            })
        ),
        "{CASE}: an unknown id is NotFound, not Stale, got {unknown:?}"
    );
}

/// The three tables with no `updated_at` token of their own (D3): a link that repositions, a link
/// that is removed without taking its project, and a per-box path that is replaced in place.
pub(super) async fn workspace_links_and_box_paths_upsert<S: WriteStore>(store: &S) {
    const CASE: &str = "workspace_links_and_box_paths_upsert";
    let workspace = store
        .create_workspace(new_workspace("links"))
        .await
        .expect(CASE);

    let link = |project: ProjectId, position: i32| WorkspaceProject {
        workspace_id: workspace.id,
        project_id: project,
        position,
    };
    store
        .upsert_workspace_project(&link(ids::PROJECT_HTUI, 5))
        .await
        .expect(CASE);
    store
        .upsert_workspace_project(&link(ids::PROJECT_AGY, 1))
        .await
        .expect(CASE);
    assert_eq!(
        store
            .workspace_projects(workspace.id)
            .await
            .expect(CASE)
            .into_iter()
            .map(|row| (row.project_id, row.position))
            .collect::<Vec<_>>(),
        vec![(ids::PROJECT_AGY, 1), (ids::PROJECT_HTUI, 5)],
        "{CASE}: links come back in position order"
    );

    store
        .upsert_workspace_project(&link(ids::PROJECT_HTUI, 0))
        .await
        .expect(CASE);
    assert_eq!(
        store
            .workspace_projects(workspace.id)
            .await
            .expect(CASE)
            .into_iter()
            .map(|row| (row.project_id, row.position))
            .collect::<Vec<_>>(),
        vec![(ids::PROJECT_HTUI, 0), (ids::PROJECT_AGY, 1)],
        "{CASE}: the second upsert repositions rather than inserting a second row"
    );

    let unknown_project = store
        .upsert_workspace_project(&link(ProjectId::new(), 2))
        .await;
    assert!(
        matches!(unknown_project, Err(StoreError::Constraint(_))),
        "{CASE}: a link to no project is Constraint, got {unknown_project:?}"
    );

    store
        .remove_workspace_project(workspace.id, ids::PROJECT_HTUI)
        .await
        .expect(CASE);
    assert_eq!(
        store
            .workspace_projects(workspace.id)
            .await
            .expect(CASE)
            .len(),
        1,
        "{CASE}: only the named link goes"
    );
    assert!(
        store
            .project(ids::PROJECT_HTUI)
            .await
            .expect(CASE)
            .is_some(),
        "{CASE}: removing a link never removes the project (D4)"
    );
    let gone = store
        .remove_workspace_project(workspace.id, ids::PROJECT_HTUI)
        .await;
    assert!(
        matches!(
            gone,
            Err(StoreError::NotFound {
                entity: "workspace_project",
                ..
            })
        ),
        "{CASE}: removing a link twice is NotFound, got {gone:?}"
    );

    let path = |root: &str| WorkspaceBoxPath {
        workspace_id: workspace.id,
        box_id: ids::BOX,
        folder_path: root.to_owned(),
        updated_at: Utc::now(),
    };
    store
        .upsert_workspace_box_path(&path("/srv/first"))
        .await
        .expect(CASE);
    store
        .upsert_workspace_box_path(&path("/srv/second"))
        .await
        .expect(CASE);
    let paths = store.workspace_box_paths(workspace.id).await.expect(CASE);
    assert_eq!(
        paths
            .iter()
            .map(|row| (row.box_id, row.folder_path.as_str()))
            .collect::<Vec<_>>(),
        vec![(ids::BOX, "/srv/second")],
        "{CASE}: the per-box path is replaced in place, never doubled (R-BOX-4)"
    );
}

/// D4's first half: a workspace delete reaches its links and its box paths, and since MOD-147 A1
/// its scope row's seed, and stops there: member projects survive. The reach is counted before
/// the act and the act reports the same struct (PRD D13).
pub(super) async fn workspace_delete_reports_its_reach<S: WriteStore>(store: &S) {
    const CASE: &str = "workspace_delete_reports_its_reach";
    let workspace = store
        .create_workspace(new_workspace("doomed"))
        .await
        .expect(CASE);
    store
        .upsert_workspace_project(&WorkspaceProject {
            workspace_id: workspace.id,
            project_id: ids::PROJECT_VULKAN,
            position: 0,
        })
        .await
        .expect(CASE);
    store
        .upsert_workspace_box_path(&WorkspaceBoxPath {
            workspace_id: workspace.id,
            box_id: ids::BOX,
            folder_path: "/srv/doomed".to_owned(),
            updated_at: Utc::now(),
        })
        .await
        .expect(CASE);

    let reach = store
        .delete_reach(DeleteTarget::Workspace(workspace.id))
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: a workspace that exists has a reach"));
    assert_eq!(
        reach,
        DeleteReach {
            workspace_links: 1,
            workspace_box_paths: 1,
            ..DeleteReach::default()
        } + scope_seed_reach(),
        "{CASE}: a workspace reaches its two tables and its scope row's seed, nothing else"
    );

    let report = store.delete_workspace(workspace.id).await.expect(CASE);
    assert_eq!(
        report, reach,
        "{CASE}: the counts shown before the act are the counts the act took (PRD D13)"
    );
    assert!(
        store.workspace(workspace.id).await.expect(CASE).is_none(),
        "{CASE}: the workspace is gone"
    );
    assert!(
        store
            .project(ids::PROJECT_VULKAN)
            .await
            .expect(CASE)
            .is_some(),
        "{CASE}: the project survives its workspace (0001_init.sql:162)"
    );
    assert!(
        store
            .delete_reach(DeleteTarget::Workspace(workspace.id))
            .await
            .expect(CASE)
            .is_none(),
        "{CASE}: a target that does not exist has no reach"
    );
    let again = store.delete_workspace(workspace.id).await;
    assert!(
        matches!(
            again,
            Err(StoreError::NotFound {
                entity: "workspace",
                ..
            })
        ),
        "{CASE}: a second delete is NotFound, got {again:?}"
    );
}

/// D9's create (its seed is `project_create_seeds_the_catalogue`'s to check) plus D3's
/// compare-and-set. `settings` is `{}` on create and is not
/// [`WriteStore::update_project`]'s to touch — that column belongs to
/// [`WriteStore::set_setting`] alone.
pub(super) async fn project_create_update_cas<S: WriteStore>(store: &S) {
    const CASE: &str = "project_create_update_cas";
    let created = store.create_project(new_project("ops")).await.expect(CASE);
    assert_eq!(
        created.settings,
        json!({}),
        "{CASE}: a created project carries an empty settings document (D9)"
    );
    assert_eq!(
        (
            created.secret_provider.as_deref(),
            created.secret_scope.as_deref()
        ),
        (None, None),
        "{CASE}: the secret columns are MOD-10's and are not written here"
    );

    let duplicate = store.create_project(new_project("ops")).await;
    assert!(
        matches!(duplicate, Err(StoreError::Constraint(_))),
        "{CASE}: a duplicate slug is Constraint, got {duplicate:?}"
    );
    assert_eq!(
        store.project(created.id).await.expect(CASE).as_ref(),
        Some(&created),
        "{CASE}: the read-back is the row the create returned"
    );

    let patch = ProjectPatch {
        name: Some("Operations".to_owned()),
        ..ProjectPatch::default()
    };
    let edited = applied(
        CASE,
        store
            .update_project(created.id, created.updated_at, patch.clone())
            .await
            .expect(CASE),
    );
    assert_eq!(edited.name, "Operations", "{CASE}: the patch applied");
    assert!(
        edited.updated_at > created.updated_at,
        "{CASE}: the store's clock advances the token"
    );
    assert_eq!(
        edited.settings,
        json!({}),
        "{CASE}: update_project never touches settings"
    );

    let current = stale(
        CASE,
        store
            .update_project(created.id, created.updated_at, patch)
            .await
            .expect(CASE),
    );
    assert_eq!(
        current, edited,
        "{CASE}: Stale carries the row as it is now"
    );

    let unknown = store
        .update_project(ProjectId::new(), edited.updated_at, ProjectPatch::default())
        .await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "project",
                ..
            })
        ),
        "{CASE}: an unknown id is NotFound, got {unknown:?}"
    );
}

/// MOD-10 M4 D7: [`ProjectPatch::secret`] writes `project.secret_provider` and
/// `project.secret_scope` together under the same compare-and-set as the other columns: set,
/// keep, a stale token, clear.
pub(super) async fn project_secret_columns_set_clear_cas<S: WriteStore>(store: &S) {
    const CASE: &str = "project_secret_columns_set_clear_cas";
    let columns = |row: &Project| (row.secret_provider.clone(), row.secret_scope.clone());
    let scope = SecretScope::new("p-vault", "dev", "/ops").expect(CASE);
    let other = SecretScope::new("p-other", "prod", "/").expect(CASE);
    let created = store
        .create_project(new_project("vault-ops"))
        .await
        .expect(CASE);

    let set = applied(
        CASE,
        store
            .update_project(
                created.id,
                created.updated_at,
                ProjectPatch {
                    secret: Some(Some(scope.clone())),
                    ..ProjectPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        columns(&set),
        (Some(INFISICAL.to_owned()), Some(scope.to_column())),
        "{CASE}: Some(Some(scope)) writes the provider and the scope's column"
    );
    assert_eq!(
        project_scope(&set),
        Ok(Some(scope.clone())),
        "{CASE}: M3's reader reads back the scope written"
    );
    assert_eq!(
        (&set.slug, &set.name, &set.description, &set.settings),
        (
            &created.slug,
            &created.name,
            &created.description,
            &created.settings
        ),
        "{CASE}: a secret-only patch keeps every other column"
    );
    assert!(
        set.updated_at > created.updated_at,
        "{CASE}: a secret write advances the token"
    );

    let renamed = applied(
        CASE,
        store
            .update_project(
                set.id,
                set.updated_at,
                ProjectPatch {
                    name: Some("Vault Ops".to_owned()),
                    ..ProjectPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(renamed.name, "Vault Ops", "{CASE}: the name patch applied");
    assert_eq!(
        columns(&renamed),
        columns(&set),
        "{CASE}: `secret: None` keeps both columns"
    );

    let current = stale(
        CASE,
        store
            .update_project(
                set.id,
                set.updated_at,
                ProjectPatch {
                    secret: Some(Some(other)),
                    ..ProjectPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        current, renamed,
        "{CASE}: Stale carries the row as it is now"
    );
    let read_back = store.project(set.id).await.expect(CASE).expect(CASE);
    assert_eq!(
        columns(&read_back),
        columns(&set),
        "{CASE}: a stale secret write changes nothing"
    );

    let cleared = applied(
        CASE,
        store
            .update_project(
                renamed.id,
                renamed.updated_at,
                ProjectPatch {
                    secret: Some(None),
                    ..ProjectPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        columns(&cleared),
        (None, None),
        "{CASE}: Some(None) clears both columns"
    );
    assert_eq!(
        store.project(cleared.id).await.expect(CASE).as_ref(),
        Some(&cleared),
        "{CASE}: the read-back is the cleared row"
    );

    assert_eq!(
        ProjectPatch::default().secret,
        None,
        "{CASE}: a default patch keeps the secret columns"
    );
}

/// PRD D13's cascade, counted before and reported after, over the fixture's fullest project.
///
/// The exact numbers are the fixture's per-project seed (5 kinds, 5 graphs, 15 phases, 10
/// templates); the rest are asserted non-zero, because a project delete that reported zero runs
/// while taking two would be the drift this case exists to catch. `phase_agents`,
/// `run_step_commits`, `run_step_trees` and `command_runs` are `0` on both stores here: the demo
/// database seeds none of the four tables. Only `pg_criteria.rs` can tell that apart from not
/// counting them at all, and its two cases do.
pub(super) async fn project_delete_takes_everything_and_says_so<S: WriteStore>(store: &S) {
    const CASE: &str = "project_delete_takes_everything_and_says_so";
    let agy_scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_AGY],
    };
    // MOD-150 M3 D8: a document link with each end in the project: one from an htui item to an
    // agy document, one from an agy item to an htui document.
    plant_versions(CASE, store, ids::AGY_ANA_1, "verdict", 1).await;
    let (_run, htui_step) = agent_step(CASE, store, ids::PROJECT_HTUI, ids::HTUI_ANA_2, None).await;
    propose_document(
        store,
        ids::HTUI_ANA_2,
        ArtifactLinkKind::Relates,
        doc_ref("agy:ANA-1", "verdict", None),
        htui_step,
    )
    .await
    .expect(CASE);
    let (_run, agy_step) = agent_step(CASE, store, ids::PROJECT_AGY, ids::AGY_FEAT_1, None).await;
    propose_document(
        store,
        ids::AGY_FEAT_1,
        ArtifactLinkKind::Implements,
        doc_ref("htui:ANA-1", "verdict", None),
        agy_step,
    )
    .await
    .expect(CASE);
    let agy_before = store
        .items(&agy_scope, &ItemFilter::default())
        .await
        .expect(CASE);

    let reach = store
        .delete_reach(DeleteTarget::Project(ids::PROJECT_HTUI))
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the fixture project has a reach"));
    let report = store.delete_project(ids::PROJECT_HTUI).await.expect(CASE);
    assert_eq!(
        report, reach,
        "{CASE}: the counts shown before the act are the counts the act took (PRD D13)"
    );

    assert_eq!(
        (
            report.item_kinds,
            report.step_graphs,
            report.phases,
            report.prompt_templates
        ),
        (5, 5, 15, 10),
        "{CASE}: the per-project seed of ANA-9 §5.10 goes whole"
    );
    assert_eq!(report.items, 8, "{CASE}: every item of the project");
    assert_eq!(
        report.document_links, 2,
        "{CASE}: a document link goes with either end (MOD-150 M3 D8)"
    );
    assert!(
        linked_documents(CASE, store, ids::AGY_FEAT_1)
            .await
            .is_empty(),
        "{CASE}: agy:FEAT-1's link to htui:ANA-1's verdict went with the document"
    );
    assert_eq!(report.workspace_links, 1, "{CASE}: the Platform membership");
    assert_eq!(report.skill_bindings, 3, "{CASE}: R-SKL-2's three bindings");
    assert_eq!(
        (
            report.repos,
            report.repo_box_paths,
            report.phase_agents,
            report.run_step_commits,
            report.run_step_trees,
            report.command_runs,
            report.workspace_box_paths
        ),
        (0, 0, 0, 0, 0, 0, 0),
        "{CASE}: tables neither store seeds for this project count zero, not one"
    );
    for (label, count) in [
        ("item_key_counters", report.item_key_counters),
        ("runs", report.runs),
        ("run_steps", report.run_steps),
        ("session_events", report.session_events),
        ("notes", report.notes),
        ("revisions", report.revisions),
        ("links", report.links),
        ("documents", report.documents),
    ] {
        assert!(
            count > 0,
            "{CASE}: the fixture gives the project {label}, so the report may not be zero"
        );
    }

    assert!(
        store
            .project(ids::PROJECT_HTUI)
            .await
            .expect(CASE)
            .is_none(),
        "{CASE}: the project is gone"
    );
    assert_eq!(
        row_ids(
            &store
                .items(&agy_scope, &ItemFilter::default())
                .await
                .expect(CASE)
        ),
        row_ids(&agy_before),
        "{CASE}: a sibling project's items are untouched"
    );
    assert_eq!(
        store
            .links(ids::AGY_FEAT_1, 1)
            .await
            .expect(CASE)
            .nodes
            .into_iter()
            .map(|node| node.item_id)
            .collect::<Vec<_>>(),
        vec![ids::AGY_FEAT_1],
        "{CASE}: the cross-project edge to htui:FEAT-2 went with the project it pointed at"
    );
    // R1 L3: htui:ANA-2's link to agy:ANA-1's verdict went with its item, leaving no row the
    // agy document would still count (tombstones included).
    assert_eq!(
        store
            .delete_reach(DeleteTarget::Project(ids::PROJECT_AGY))
            .await
            .expect(CASE)
            .unwrap_or_else(|| panic!("{CASE}: agy has a reach"))
            .document_links,
        0,
        "{CASE}: no link from a deleted item survives into agy's document links"
    );
}

/// D4's seed on a fresh project, read back through the trait: five graphs, fifteen phases, five
/// kinds and — by count alone, through `delete_reach` — ten templates. D3's table is repeated
/// here as a literal so the case checks the seed against the PRD and ANA-2 §4.1, not against
/// `seed::KINDS`, which is what it is meant to check; the `seed` module's own unit tests pin the
/// table's self-consistency (reserved names, bodies, density) with no store at all.
///
/// Template *content* and the counter's absence are per-backend facts no trait reader returns:
/// `mem.rs::seeded_templates_carry_the_shipped_bodies` and
/// `mem.rs::seed_never_writes_a_counter_row`; on Postgres,
/// `pg_criteria.rs::seeded_templates_carry_the_shipped_bodies` and
/// `pg_criteria.rs::seed_never_writes_a_counter_row`.
pub(super) async fn project_create_seeds_the_catalogue<S: WriteStore>(store: &S) {
    const CASE: &str = "project_create_seeds_the_catalogue";
    /// One phase of the table below: `(name, input_kinds, gate_hard)`, the three columns D3
    /// varies. Named rather than written inline because `clippy::type_complexity` refuses the
    /// nested tuple otherwise.
    type PhaseRow = (&'static str, &'static [&'static str], bool);
    /// `(graph and kind name, prefix, description, phases)`.
    type KindRow = (
        &'static str,
        &'static str,
        &'static str,
        &'static [PhaseRow],
    );
    /// D3's table, in `item_kind.position` order — PRD D3/D5 and ANA-2 `:307-319`, not the
    /// `seed` module.
    const TABLE: [KindRow; 5] = [
        (
            "analysis",
            "ANA",
            "A question answered in writing",
            &[("research", &[], false), ("verdict", &["research"], true)],
        ),
        (
            "feature",
            "FEAT",
            "New behaviour",
            &[
                ("prd", &[], true),
                ("plan", &["prd"], true),
                ("implement", &["plan", "review"], false),
                ("review", &["implement"], false),
            ],
        ),
        (
            "bug",
            "FIX",
            "Behaviour that is wrong",
            &[
                ("reproduce", &[], false),
                ("fix", &["reproduce", "review"], false),
                ("review", &["fix"], false),
            ],
        ),
        (
            "refactor",
            "CLEAN",
            "Behaviour kept, shape improved",
            &[
                ("plan", &[], false),
                ("implement", &["plan", "review"], false),
                ("review", &["implement"], false),
            ],
        ),
        (
            "tooling",
            "TOOL",
            "The workshop rather than the product",
            &[
                ("plan", &[], false),
                ("implement", &["plan", "review"], false),
                ("review", &["implement"], false),
            ],
        ),
    ];

    let project = store
        .create_project(new_project("seeded"))
        .await
        .expect(CASE);
    let p = project.id;

    // (a) graphs, by name bytes
    let graphs = store.step_graphs(p).await.expect(CASE);
    assert_eq!(
        graphs
            .iter()
            .map(|graph| graph.name.as_str())
            .collect::<Vec<_>>(),
        ["analysis", "bug", "feature", "refactor", "tooling"],
        "{CASE}: five default graphs, ordered by name bytes (a)"
    );
    for graph in &graphs {
        assert_eq!(
            graph.scope,
            GraphScope::Project(p),
            "{CASE}: `{}` is the new project's (a)",
            graph.name
        );
        assert_eq!(
            graph.description,
            format!("Default graph for {} items", graph.name),
            "{CASE}: `{}` description (a)",
            graph.name
        );
    }

    // (b) kinds, by position; each default graph is the graph of the same name
    let kinds = store.item_kinds(p).await.expect(CASE);
    assert_eq!(
        kinds
            .iter()
            .map(|kind| (kind.prefix.as_str(), kind.name.as_str(), kind.position))
            .collect::<Vec<_>>(),
        TABLE
            .iter()
            .enumerate()
            .map(|(position, (name, prefix, ..))| (*prefix, *name, position as i32))
            .collect::<Vec<_>>(),
        "{CASE}: five kinds, positions dense from 0 (b)"
    );
    for (kind, (_, _, description, _)) in kinds.iter().zip(TABLE.iter()) {
        let graph = graphs
            .iter()
            .find(|graph| graph.id == kind.default_graph_id)
            .unwrap_or_else(|| panic!("{CASE}: `{}` has a default graph (b)", kind.prefix));
        assert_eq!(
            graph.name, kind.name,
            "{CASE}: `{}`'s graph is its namesake (b)",
            kind.prefix
        );
        assert_eq!(
            kind.description, *description,
            "{CASE}: `{}` description (b)",
            kind.prefix
        );
    }

    // (c) every graph's phases are D3's rows; (d) none is a reserved template name
    for (name, _, _, expected) in TABLE {
        let graph = graphs
            .iter()
            .find(|graph| graph.name == name)
            .unwrap_or_else(|| panic!("{CASE}: graph `{name}` (c)"));
        let phases = store.phases(graph.id).await.expect(CASE);
        let got: Vec<(&str, Vec<&str>, bool)> = phases
            .iter()
            .map(|phase| {
                (
                    phase.name.as_str(),
                    phase.input_kinds.iter().map(String::as_str).collect(),
                    phase.gate_hard,
                )
            })
            .collect();
        let want: Vec<(&str, Vec<&str>, bool)> = expected
            .iter()
            .map(|(phase, inputs, hard)| (*phase, inputs.to_vec(), *hard))
            .collect();
        assert_eq!(got, want, "{CASE}: `{name}` phases are D3's rows (c)");

        for (position, phase) in phases.iter().enumerate() {
            assert_eq!(
                phase.graph_id, graph.id,
                "{CASE}: `{name}`/`{}` (c)",
                phase.name
            );
            assert_eq!(
                phase.position, position as i32,
                "{CASE}: `{name}` positions are dense from 0 (c)"
            );
            if position == 0 {
                assert!(
                    phase.input_kinds.is_empty(),
                    "{CASE}: `{name}` position 0 reads nothing (c)"
                );
            }
            assert_eq!(
                (
                    phase.fan_out,
                    phase.gate,
                    phase.retry_limit,
                    phase.isolation,
                    phase.command_queue,
                    phase.verify_command.as_deref(),
                    phase.template_version,
                    phase.token_budget,
                ),
                (
                    1,
                    Gate::Always,
                    1,
                    None,
                    CommandQueue::FanOutOnly,
                    None,
                    None,
                    None
                ),
                "{CASE}: `{name}`/`{}` carries ANA-2's frozen defaults (c)",
                phase.name
            );
            assert_eq!(
                phase.output_kind, phase.name,
                "{CASE}: output_kind = name (c)"
            );
            assert_eq!(
                phase.template_name, phase.name,
                "{CASE}: template_name = name (c)"
            );
            assert_eq!(
                TemplateRole::of_name(&phase.name),
                TemplateRole::Phase,
                "{CASE}: `{}` is a phase name, not `judge`/`handoff` (d)",
                phase.name
            );
        }
    }

    // (e) the count of what was seeded, templates included
    let reach = store
        .delete_reach(DeleteTarget::Project(p))
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the project exists (e)"));
    assert_eq!(
        (
            reach.step_graphs,
            reach.phases,
            reach.item_kinds,
            reach.prompt_templates
        ),
        (5, 15, 5, 10),
        "{CASE}: 5 graphs, 15 phases, 5 kinds, 10 templates (e)"
    );
    assert_eq!(
        (reach.items, reach.item_key_counters),
        (0, 0),
        "{CASE}: the seed mints no item and writes no counter row (e)"
    );

    // (f) the counter is lazy: the first mint under FEAT is FEAT-1
    let feat = kinds
        .iter()
        .find(|kind| kind.prefix == "FEAT")
        .unwrap_or_else(|| panic!("{CASE}: FEAT (f)"));
    let minted = store
        .mint_item(new_item(p, feat.id, "first"))
        .await
        .expect(CASE);
    assert_eq!(
        minted.key, "FEAT-1",
        "{CASE}: no counter row was seeded (f)"
    );

    // (g) an unknown creator is refused before anything is written
    let mut orphan = new_project("orphan");
    orphan.created_by = UserId::new();
    let orphan_id = orphan.id;
    let refused = store.create_project(orphan).await;
    assert!(
        matches!(refused, Err(StoreError::Constraint(_))),
        "{CASE}: an unknown created_by is Constraint, got {refused:?} (g)"
    );
    assert!(
        store.project(orphan_id).await.expect(CASE).is_none(),
        "{CASE}: no project row survives the refusal (g)"
    );
    assert!(
        store.step_graphs(orphan_id).await.expect(CASE).is_empty(),
        "{CASE}: no graph survives the refusal (g)"
    );
    assert!(
        store.item_kinds(orphan_id).await.expect(CASE).is_empty(),
        "{CASE}: no kind survives the refusal (g)"
    );
}

/// D10's `uq_repo_primary` rule: promoting the second repo demotes the first inside the same
/// transaction, and the demoted row's own token advances because its column changed.
pub(super) async fn repo_round_trip_and_primary_flag<S: WriteStore>(store: &S) {
    const CASE: &str = "repo_round_trip_and_primary_flag";
    let core = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", true))
        .await
        .expect(CASE);
    let docs = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "docs", false))
        .await
        .expect(CASE);
    assert!(core.is_primary && !docs.is_primary, "{CASE}: as requested");

    let duplicate = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", false))
        .await;
    assert!(
        matches!(duplicate, Err(StoreError::Constraint(_))),
        "{CASE}: a duplicate (project, name) is Constraint, got {duplicate:?}"
    );
    let orphan = store
        .create_repo(new_repo(ProjectId::new(), "core", false))
        .await;
    assert!(
        matches!(orphan, Err(StoreError::Constraint(_))),
        "{CASE}: a repo of no project is Constraint, got {orphan:?}"
    );

    assert_eq!(
        store
            .repos(ids::PROJECT_HTUI)
            .await
            .expect(CASE)
            .into_iter()
            .map(|row| row.name)
            .collect::<Vec<_>>(),
        vec!["core".to_owned(), "docs".to_owned()],
        "{CASE}: repos come back in name byte order"
    );

    let promoted = applied(
        CASE,
        store
            .update_repo(
                docs.id,
                docs.updated_at,
                RepoPatch {
                    is_primary: Some(true),
                    remote_url: Some(None),
                    ..RepoPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert!(
        promoted.is_primary,
        "{CASE}: the second repo is now primary"
    );
    assert_eq!(
        promoted.remote_url, None,
        "{CASE}: `Some(None)` clears the URL, `None` would have left it"
    );
    let demoted = store
        .repos(ids::PROJECT_HTUI)
        .await
        .expect(CASE)
        .into_iter()
        .find(|row| row.id == core.id)
        .unwrap_or_else(|| panic!("{CASE}: the first repo survives the promotion"));
    assert!(
        !demoted.is_primary,
        "{CASE}: promoting one demotes the other, so uq_repo_primary never trips (D10)"
    );
    assert!(
        demoted.updated_at > core.updated_at,
        "{CASE}: the demoted row's column changed, so its token changed too"
    );

    let spent = stale(
        CASE,
        store
            .update_repo(core.id, core.updated_at, RepoPatch::default())
            .await
            .expect(CASE),
    );
    assert_eq!(spent, demoted, "{CASE}: Stale carries the row as it is now");
    let unknown = store
        .update_repo(RepoId::new(), core.updated_at, RepoPatch::default())
        .await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "repo", .. })),
        "{CASE}: an unknown id is NotFound, got {unknown:?}"
    );

    let path = |local: &str| RepoBoxPath {
        repo_id: core.id,
        box_id: ids::BOX,
        local_path: local.to_owned(),
        updated_at: Utc::now(),
    };
    store
        .upsert_repo_box_path(&path("/src/one"))
        .await
        .expect(CASE);
    store
        .upsert_repo_box_path(&path("/src/two"))
        .await
        .expect(CASE);
    assert_eq!(
        store
            .repo_box_paths(core.id)
            .await
            .expect(CASE)
            .into_iter()
            .map(|row| (row.box_id, row.local_path))
            .collect::<Vec<_>>(),
        vec![(ids::BOX, "/src/two".to_owned())],
        "{CASE}: the per-box checkout path is replaced in place (R-BOX-4)"
    );

    // MOD-145 P3: a folder round-trips its kind, with no remote and no branch; a git row reads
    // back as git, live.
    let notes = store
        .create_repo(NewRepo {
            vcs: Vcs::Folder,
            remote_url: None,
            default_branch: None,
            ..new_repo(ids::PROJECT_HTUI, "notes", false)
        })
        .await
        .expect(CASE);
    assert_eq!(
        (
            notes.vcs,
            notes.remote_url.as_deref(),
            notes.default_branch.as_deref(),
            notes.archived_at,
        ),
        (Vcs::Folder, None, None, None),
        "{CASE}: the create answers the folder as written"
    );
    let rows = store.repos(ids::PROJECT_HTUI).await.expect(CASE);
    assert_eq!(
        rows.iter().find(|row| row.id == notes.id),
        Some(&notes),
        "{CASE}: the folder reads back as it was created"
    );
    assert!(
        rows.iter()
            .filter(|row| row.id != notes.id)
            .all(|row| row.vcs == Vcs::Git && row.default_branch.is_some() && row.is_live()),
        "{CASE}: every other row is a live git repo with its branch, got {rows:?}"
    );
}

/// MOD-7 milestone 4 (plan D104, D105): `infer_repo_box_path`, the insert-if-absent writer path
/// inference uses. An empty pair is written and answers `true`; a second call answers `false` and
/// changes nothing; a row `upsert_repo_box_path` wrote is never replaced, and the manual writer
/// still replaces an inferred row; an unknown repo or box is `Constraint` and writes nothing.
pub(super) async fn infer_repo_box_path_inserts_only_where_absent<S: WriteStore>(store: &S) {
    const CASE: &str = "infer_repo_box_path_inserts_only_where_absent";
    let core = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", true))
        .await
        .expect(CASE);
    let docs = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "docs", false))
        .await
        .expect(CASE);
    let row = |repo: RepoId, local: &str| RepoBoxPath {
        repo_id: repo,
        box_id: ids::BOX,
        local_path: local.to_owned(),
        updated_at: Utc::now(),
    };
    let paths = |repo: RepoId| async move {
        store
            .repo_box_paths(repo)
            .await
            .expect(CASE)
            .into_iter()
            .map(|held| (held.box_id, held.local_path))
            .collect::<Vec<_>>()
    };

    // 1. An empty pair is written.
    assert!(
        store
            .infer_repo_box_path(&row(core.id, "/src/inferred"))
            .await
            .expect(CASE),
        "{CASE}: an empty pair is written and answers true"
    );
    assert_eq!(
        paths(core.id).await,
        vec![(ids::BOX, "/src/inferred".to_owned())],
        "{CASE}: the inferred row is the only row for the repo"
    );

    // 2. A second inference changes nothing.
    assert!(
        !store
            .infer_repo_box_path(&row(core.id, "/src/other"))
            .await
            .expect(CASE),
        "{CASE}: a held pair answers false"
    );
    assert_eq!(
        paths(core.id).await,
        vec![(ids::BOX, "/src/inferred".to_owned())],
        "{CASE}: a second inference never replaces a row"
    );

    // 3. A manual row stands.
    store
        .upsert_repo_box_path(&row(docs.id, "/src/manual"))
        .await
        .expect(CASE);
    assert!(
        !store
            .infer_repo_box_path(&row(docs.id, "/src/guess"))
            .await
            .expect(CASE),
        "{CASE}: a manual row answers false"
    );
    assert_eq!(
        paths(docs.id).await,
        vec![(ids::BOX, "/src/manual".to_owned())],
        "{CASE}: the manual row stands (PRD: a manual row is never replaced by inference)"
    );

    // 4. The manual writer still replaces an inferred row.
    store
        .upsert_repo_box_path(&row(core.id, "/src/by-hand"))
        .await
        .expect(CASE);
    assert_eq!(
        paths(core.id).await,
        vec![(ids::BOX, "/src/by-hand".to_owned())],
        "{CASE}: the manual writer replaces an inferred row"
    );

    // 5. An unknown repo is refused.
    let no_repo = store
        .infer_repo_box_path(&RepoBoxPath {
            repo_id: RepoId::new(),
            ..row(core.id, "/src/nowhere")
        })
        .await;
    assert!(
        matches!(no_repo, Err(StoreError::Constraint(_))),
        "{CASE}: an unknown repo is Constraint, got {no_repo:?}"
    );

    // 6. An unknown box is refused and writes nothing.
    let no_box = store
        .infer_repo_box_path(&RepoBoxPath {
            box_id: BoxId::new(),
            ..row(docs.id, "/src/nowhere")
        })
        .await;
    assert!(
        matches!(no_box, Err(StoreError::Constraint(_))),
        "{CASE}: an unknown box is Constraint, got {no_box:?}"
    );
    assert_eq!(
        paths(docs.id).await,
        vec![(ids::BOX, "/src/manual".to_owned())],
        "{CASE}: a refused inference writes nothing"
    );
}

/// D11's three seam-side rules and PRD D12's rename semantics: old keys keep their text, the old
/// counter survives, and the next mint under the kind starts the new prefix at 1.
///
/// The middle fact is the one no trait reader can see, so it is asserted per backend, which
/// `mem.rs::renamed_prefix_leaves_the_old_counter_row` does by reading `item_key_counter` directly
/// and `pg_criteria.rs::renamed_prefix_leaves_the_old_counter_row` off the table.
pub(super) async fn item_kind_round_trip_and_prefix_rules<S: WriteStore>(store: &S) {
    const CASE: &str = "item_kind_round_trip_and_prefix_rules";
    for (label, prefix) in [
        ("lowercase", "feat"),
        ("leading digit", "1A"),
        ("one byte", "A"),
        ("seventeen bytes", "ABCDEFGHIJKLMNOPQ"),
        ("a hyphen", "AN-A"),
    ] {
        let refused = store
            .create_item_kind(new_item_kind(
                ids::PROJECT_HTUI,
                prefix,
                &format!("kind {label}"),
                ids::GRAPH_HTUI_ANA,
            ))
            .await;
        assert!(
            matches!(refused, Err(StoreError::Constraint(_))),
            "{CASE}: a prefix with {label} is Constraint, got {refused:?}"
        );
    }

    let taken_prefix = store
        .create_item_kind(new_item_kind(
            ids::PROJECT_HTUI,
            "ANA",
            "second analysis",
            ids::GRAPH_HTUI_ANA,
        ))
        .await;
    assert!(
        matches!(taken_prefix, Err(StoreError::Constraint(_))),
        "{CASE}: (project, prefix) is unique, got {taken_prefix:?}"
    );
    let foreign_graph = store
        .create_item_kind(new_item_kind(
            ids::PROJECT_HTUI,
            "SPEC",
            "specification",
            ids::GRAPH_AGY_FEAT,
        ))
        .await;
    assert!(
        matches!(foreign_graph, Err(StoreError::Constraint(_))),
        "{CASE}: a default graph from another project is Constraint, got {foreign_graph:?}"
    );

    let created = store
        .create_item_kind(new_item_kind(
            ids::PROJECT_HTUI,
            "SPEC",
            "specification",
            ids::GRAPH_HTUI_ANA,
        ))
        .await
        .expect(CASE);
    assert_eq!(created.prefix, "SPEC", "{CASE}: the request's prefix");

    let kinds = store.item_kinds(ids::PROJECT_HTUI).await.expect(CASE);
    assert_eq!(
        kinds
            .iter()
            .map(|row| row.prefix.as_str())
            .collect::<Vec<_>>(),
        vec!["ANA", "FEAT", "FIX", "CLEAN", "TOOL", "SPEC"],
        "{CASE}: kinds come back in position order, the fresh one last at position 9"
    );

    let ana = kinds
        .iter()
        .find(|row| row.id == ids::KIND_HTUI_ANA)
        .unwrap_or_else(|| panic!("{CASE}: the fixture kind"))
        .clone();
    let renamed = applied(
        CASE,
        store
            .update_item_kind(
                ana.id,
                ana.updated_at,
                ItemKindPatch {
                    prefix: Some("ANL".to_owned()),
                    ..ItemKindPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(renamed.prefix, "ANL", "{CASE}: the rename landed");
    assert_eq!(
        store
            .item(ids::HTUI_ANA_2)
            .await
            .expect(CASE)
            .unwrap_or_else(|| panic!("{CASE}: the fixture item"))
            .key,
        "ANA-2",
        "{CASE}: key_prefix is copied at mint time and never rewritten (ANA-9 §4.1)"
    );
    let minted = store
        .mint_item(new_item(
            ids::PROJECT_HTUI,
            ids::KIND_HTUI_ANA,
            "after the rename",
        ))
        .await
        .expect(CASE);
    assert_eq!(
        minted.key, "ANL-1",
        "{CASE}: the counter is keyed by prefix, so the new prefix mints from 1 (PRD D12)"
    );

    let spent = stale(
        CASE,
        store
            .update_item_kind(ana.id, ana.updated_at, ItemKindPatch::default())
            .await
            .expect(CASE),
    );
    assert_eq!(spent, renamed, "{CASE}: Stale carries the row as it is now");
    let bad_rename = store
        .update_item_kind(
            renamed.id,
            renamed.updated_at,
            ItemKindPatch {
                prefix: Some("anl".to_owned()),
                ..ItemKindPatch::default()
            },
        )
        .await;
    assert!(
        matches!(bad_rename, Err(StoreError::Constraint(_))),
        "{CASE}: the prefix rule applies to a rename too, got {bad_rename:?}"
    );
    let stale_and_invalid = stale(
        CASE,
        store
            .update_item_kind(
                renamed.id,
                ana.updated_at,
                ItemKindPatch {
                    prefix: Some("anl".to_owned()),
                    ..ItemKindPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        stale_and_invalid, renamed,
        "{CASE}: a spent token and an invalid prefix together answer Stale, not Constraint - the \
         compare-and-set is checked first, the way a slug collision already is (review M2)"
    );
    let unknown = store
        .update_item_kind(ItemKindId::new(), ana.updated_at, ItemKindPatch::default())
        .await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "item_kind",
                ..
            })
        ),
        "{CASE}: an unknown id is NotFound, got {unknown:?}"
    );
}

/// D6: a kind items point at cannot be deleted, and the refusal names the count rather than a
/// constraint name. An unreferenced kind goes, and goes only once.
pub(super) async fn item_kind_delete_refused_while_referenced<S: WriteStore>(store: &S) {
    const CASE: &str = "item_kind_delete_refused_while_referenced";
    let held = store.delete_item_kind(ids::KIND_HTUI_ANA).await;
    match held {
        Err(StoreError::Constraint(text)) => assert!(
            text.contains("held by 2 items"),
            "{CASE}: the refusal names what holds it (D6), got `{text}`"
        ),
        other => panic!("{CASE}: a referenced kind is Constraint, got {other:?}"),
    }
    assert!(
        store
            .item_kinds(ids::PROJECT_HTUI)
            .await
            .expect(CASE)
            .iter()
            .any(|row| row.id == ids::KIND_HTUI_ANA),
        "{CASE}: the refused delete removed nothing"
    );

    let fresh = store
        .create_item_kind(new_item_kind(
            ids::PROJECT_HTUI,
            "SPEC",
            "specification",
            ids::GRAPH_HTUI_ANA,
        ))
        .await
        .expect(CASE);
    store.delete_item_kind(fresh.id).await.expect(CASE);
    assert!(
        !store
            .item_kinds(ids::PROJECT_HTUI)
            .await
            .expect(CASE)
            .iter()
            .any(|row| row.id == fresh.id),
        "{CASE}: an unreferenced kind goes"
    );
    let again = store.delete_item_kind(fresh.id).await;
    assert!(
        matches!(
            again,
            Err(StoreError::NotFound {
                entity: "item_kind",
                ..
            })
        ),
        "{CASE}: a second delete is NotFound, got {again:?}"
    );
}

/// The graph and its phases: uniqueness the database owns, the reserved names D11 owns, and
/// [`PhasePatch`]'s six columns — `token_budget` is not among them, because the `Phase` rung of
/// [`WriteStore::set_setting`] is that column's one writer (D8).
pub(super) async fn step_graph_and_phase_round_trip<S: WriteStore>(store: &S) {
    const CASE: &str = "step_graph_and_phase_round_trip";
    let graph = store
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Project(ids::PROJECT_HTUI),
            name: "release".to_owned(),
            description: "Cut a release".to_owned(),
            is_override: false,
        })
        .await
        .expect(CASE);

    let duplicate = store
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Project(ids::PROJECT_HTUI),
            name: "analysis".to_owned(),
            description: String::new(),
            is_override: false,
        })
        .await;
    assert!(
        matches!(duplicate, Err(StoreError::Constraint(_))),
        "{CASE}: (project, name) is unique, got {duplicate:?}"
    );

    assert_eq!(
        store
            .step_graphs(ids::PROJECT_HTUI)
            .await
            .expect(CASE)
            .into_iter()
            .map(|row| row.name)
            .collect::<Vec<_>>(),
        vec![
            "analysis".to_owned(),
            "bug".to_owned(),
            "feature".to_owned(),
            "refactor".to_owned(),
            "release".to_owned(),
            "tooling".to_owned(),
        ],
        "{CASE}: graphs come back in name byte order"
    );

    let collision = store
        .update_step_graph(
            graph.id,
            graph.updated_at,
            StepGraphPatch {
                name: Some("analysis".to_owned()),
                ..StepGraphPatch::default()
            },
        )
        .await;
    assert!(
        matches!(collision, Err(StoreError::Constraint(_))),
        "{CASE}: a rename into a taken name is Constraint, got {collision:?}"
    );
    let described = applied(
        CASE,
        store
            .update_step_graph(
                graph.id,
                graph.updated_at,
                StepGraphPatch {
                    description: Some("Tag and publish".to_owned()),
                    ..StepGraphPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (described.description.as_str(), described.name.as_str()),
        ("Tag and publish", "release"),
        "{CASE}: `None` leaves the column the patch does not name"
    );
    let spent_graph = stale(
        CASE,
        store
            .update_step_graph(graph.id, graph.updated_at, StepGraphPatch::default())
            .await
            .expect(CASE),
    );
    assert_eq!(
        spent_graph, described,
        "{CASE}: Stale carries the graph as it is now"
    );
    let unknown_graph = store
        .update_step_graph(
            StepGraphId::new(),
            graph.updated_at,
            StepGraphPatch::default(),
        )
        .await;
    assert!(
        matches!(
            unknown_graph,
            Err(StoreError::NotFound {
                entity: "step_graph",
                ..
            })
        ),
        "{CASE}: an unknown graph is NotFound, got {unknown_graph:?}"
    );

    let phase = store
        .create_phase(&new_phase(graph.id, 0, "cut"))
        .await
        .expect(CASE);
    assert_eq!(phase.name, "cut", "{CASE}: the row the caller built");

    for reserved in ["judge", "handoff"] {
        let refused = store.create_phase(&new_phase(graph.id, 7, reserved)).await;
        assert!(
            matches!(refused, Err(StoreError::Constraint(_))),
            "{CASE}: `{reserved}` is a template role, not a phase name (D11), got {refused:?}"
        );
    }
    let taken_position = store
        .create_phase(&new_phase(ids::GRAPH_HTUI_FEAT, 0, "rehearse"))
        .await;
    assert!(
        matches!(taken_position, Err(StoreError::Constraint(_))),
        "{CASE}: (graph, position) is unique, got {taken_position:?}"
    );
    let taken_name = store
        .create_phase(&new_phase(ids::GRAPH_HTUI_FEAT, 9, "prd"))
        .await;
    assert!(
        matches!(taken_name, Err(StoreError::Constraint(_))),
        "{CASE}: (graph, name) is unique, got {taken_name:?}"
    );
    let orphan = store
        .create_phase(&new_phase(StepGraphId::new(), 0, "cut"))
        .await;
    assert!(
        matches!(orphan, Err(StoreError::Constraint(_))),
        "{CASE}: a phase of no graph is Constraint, got {orphan:?}"
    );

    assert_eq!(
        store
            .phases(ids::GRAPH_HTUI_FEAT)
            .await
            .expect(CASE)
            .into_iter()
            .map(|row| (row.position, row.name))
            .collect::<Vec<_>>(),
        vec![
            (0, "prd".to_owned()),
            (1, "plan".to_owned()),
            (2, "implement".to_owned()),
            (3, "review".to_owned()),
        ],
        "{CASE}: phases come back in position order"
    );

    let edited = applied(
        CASE,
        store
            .update_phase(
                phase.id,
                phase.updated_at,
                PhasePatch {
                    name: Some("tag".to_owned()),
                    position: Some(3),
                    template_name: Some("plan".to_owned()),
                    gate_hard: Some(true),
                    input_kinds: Some(vec!["plan".to_owned()]),
                    persona: None,
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            edited.name.as_str(),
            edited.position,
            edited.template_name.as_str(),
            edited.gate_hard,
            edited.input_kinds.as_slice()
        ),
        ("tag", 3, "plan", true, ["plan".to_owned()].as_slice()),
        "{CASE}: the five columns the patch sets (it leaves `persona` untouched)"
    );
    assert_eq!(
        edited.token_budget, None,
        "{CASE}: the patch has no token_budget to write (D8)"
    );

    let reserved_rename = store
        .update_phase(
            edited.id,
            edited.updated_at,
            PhasePatch {
                name: Some("judge".to_owned()),
                ..PhasePatch::default()
            },
        )
        .await;
    assert!(
        matches!(reserved_rename, Err(StoreError::Constraint(_))),
        "{CASE}: a phase cannot be renamed into a reserved name either, got {reserved_rename:?}"
    );
    let spent = stale(
        CASE,
        store
            .update_phase(phase.id, phase.updated_at, PhasePatch::default())
            .await
            .expect(CASE),
    );
    assert_eq!(spent, edited, "{CASE}: Stale carries the row as it is now");
    let stale_and_reserved = stale(
        CASE,
        store
            .update_phase(
                phase.id,
                phase.updated_at,
                PhasePatch {
                    name: Some("judge".to_owned()),
                    ..PhasePatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        stale_and_reserved, edited,
        "{CASE}: a spent token and a reserved name together answer Stale, not Constraint - the \
         compare-and-set is checked first, the way a (graph, name) collision already is (review M2)"
    );
    let unknown = store
        .update_phase(PhaseId::new(), phase.updated_at, PhasePatch::default())
        .await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "step_graph_phase",
                ..
            })
        ),
        "{CASE}: an unknown id is NotFound, got {unknown:?}"
    );

    // MOD-9 D80, D95: `is_override` is written at create and read back; last, so the name list
    // above is the graphs a non-override create leaves.
    let marked = store
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Project(ids::PROJECT_HTUI),
            name: "release-override".to_owned(),
            description: String::new(),
            is_override: true,
        })
        .await
        .expect(CASE);
    assert!(marked.is_override, "{CASE}: create writes is_override");
    assert!(!graph.is_override, "{CASE}: and false stays false");
    let listed = store.step_graphs(ids::PROJECT_HTUI).await.expect(CASE);
    assert!(
        listed
            .iter()
            .any(|row| row.id == marked.id && row.is_override),
        "{CASE}: is_override reads back"
    );
}

/// D7's promise on the rung every key accepts: every refusal is a `Constraint` carrying the rule,
/// and nothing is clamped into a number the writer did not ask for.
///
/// The token is read first rather than assumed: migration `0002` seeds the ten rows on Postgres and
/// `MemStore` loads none, so `expected` is `Some` on one store and `None` on the other and the case
/// must pass on both.
pub(super) async fn settings_app_rung_validates_and_cas<S: WriteStore>(store: &S) {
    const CASE: &str = "settings_app_rung_validates_and_cas";
    let before = store
        .setting(SettingRung::App, SettingKey::TokenBudget)
        .await
        .expect(CASE);
    let token = before.as_ref().map(|row| row.updated_at);

    let written = applied(
        CASE,
        store
            .set_setting(
                SettingRung::App,
                SettingKey::TokenBudget,
                json!(90_000),
                token,
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        written.value,
        Some(json!(90_000)),
        "{CASE}: the value as stored comes back"
    );
    assert_eq!(
        store
            .setting(SettingRung::App, SettingKey::TokenBudget)
            .await
            .expect(CASE),
        Some(written.clone()),
        "{CASE}: the read-back is the row the write returned"
    );

    for (label, key, value) in [
        ("zero", SettingKey::TokenBudget, json!(0)),
        ("a string", SettingKey::TokenBudget, json!("120000")),
        ("a float", SettingKey::TokenBudget, json!(1.5)),
        ("three hops", SettingKey::UpstreamHops, json!(3)),
        (
            "half the budget and one basis point",
            SettingKey::PromptReserveFraction,
            json!(0.5001),
        ),
        (
            "more files than a u32",
            SettingKey::ExcerptMaxFiles,
            json!(i64::from(u32::MAX) + 1),
        ),
        (
            "a head above the current line cap",
            SettingKey::ExcerptHeadLines,
            json!(500),
        ),
    ] {
        let refused = store
            .set_setting(SettingRung::App, key, value.clone(), None)
            .await;
        match refused {
            Err(StoreError::Constraint(text)) => assert!(
                text.contains(key.key()),
                "{CASE}: the refusal of {label} names its key, got `{text}`"
            ),
            other => panic!("{CASE}: {label} is refused, not clamped, got {other:?}"),
        }
    }
    assert_eq!(
        store
            .setting(SettingRung::App, SettingKey::TokenBudget)
            .await
            .expect(CASE)
            .and_then(|row| row.value),
        Some(json!(90_000)),
        "{CASE}: a refused write stored nothing"
    );

    let spent = stale(
        CASE,
        store
            .set_setting(
                SettingRung::App,
                SettingKey::TokenBudget,
                json!(80_000),
                token,
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        spent, written,
        "{CASE}: a spent token is Stale carrying the setting as stored now"
    );

    let cleared = applied(
        CASE,
        store
            .clear_setting(
                SettingRung::App,
                SettingKey::TokenBudget,
                written.updated_at,
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        cleared.value, None,
        "{CASE}: a clear always answers with no value"
    );
    assert!(
        store
            .setting(SettingRung::App, SettingKey::TokenBudget)
            .await
            .expect(CASE)
            .is_none(),
        "{CASE}: the App row is deleted, so the compiled-in default answers (D7)"
    );
    let gone = store
        .clear_setting(
            SettingRung::App,
            SettingKey::TokenBudget,
            written.updated_at,
        )
        .await;
    assert!(
        matches!(
            gone,
            Err(StoreError::NotFound {
                entity: "app_setting",
                ..
            })
        ),
        "{CASE}: clearing what is not there is NotFound, got {gone:?}"
    );

    let reinserted = applied(
        CASE,
        store
            .set_setting(
                SettingRung::App,
                SettingKey::TokenBudget,
                json!(70_000),
                None,
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        reinserted.value,
        Some(json!(70_000)),
        "{CASE}: `expected: None` is the insert after a clear (D8)"
    );
    let occupied = stale(
        CASE,
        store
            .set_setting(
                SettingRung::App,
                SettingKey::TokenBudget,
                json!(60_000),
                None,
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        occupied, reinserted,
        "{CASE}: `expected: None` against a row that exists is Stale, never an overwrite"
    );
}

/// PRD's "`project.settings` loses nothing": one key is merged in, every other key comes back
/// equal, and the clear takes only what it wrote. The `mem.rs` twin
/// `set_setting_project_rung_leaves_unknown_keys_byte_identical` asserts the stronger byte
/// identity, which JSONB's key normalisation makes unassertable across both stores; the Postgres
/// twin is `pg_criteria.rs::set_setting_project_rung_changes_only_settings_and_updated_at`, which
/// diffs the whole row to prove the merge touches nothing but `settings` and `updated_at`.
pub(super) async fn settings_project_rung_merges_keys<S: WriteStore>(store: &S) {
    const CASE: &str = "settings_project_rung_merges_keys";
    let rung = SettingRung::Project(ids::PROJECT_HTUI);
    let project = store
        .project(ids::PROJECT_HTUI)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the fixture project"));
    let before = settings_map(CASE, &project.settings);
    assert!(
        !before.is_empty(),
        "{CASE}: the fixture seeds keys this write must not disturb"
    );

    let wrong_rung = store
        .set_setting(rung, SettingKey::ExcerptMaxFiles, json!(3), None)
        .await;
    assert!(
        matches!(wrong_rung, Err(StoreError::Constraint(_))),
        "{CASE}: a key the project rung does not accept is Constraint, got {wrong_rung:?}"
    );
    let no_token = store
        .set_setting(rung, SettingKey::UpstreamHops, json!(2), None)
        .await;
    assert!(
        matches!(no_token, Err(StoreError::Constraint(_))),
        "{CASE}: `expected: None` on a rung whose row always exists is misuse, got {no_token:?}"
    );

    let written = applied(
        CASE,
        store
            .set_setting(
                rung,
                SettingKey::UpstreamHops,
                json!(2),
                Some(project.updated_at),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(written.value, Some(json!(2)), "{CASE}: the value as stored");

    let merged = settings_map(
        CASE,
        &store
            .project(ids::PROJECT_HTUI)
            .await
            .expect(CASE)
            .unwrap_or_else(|| panic!("{CASE}: the project survives its own settings write"))
            .settings,
    );
    assert_eq!(
        merged.get("upstream_hops"),
        Some(&json!(2)),
        "{CASE}: the project rung writes the key `resolve_hops` reads, not the App key (flag A)"
    );
    for (key, value) in &before {
        assert_eq!(
            merged.get(key),
            Some(value),
            "{CASE}: `{key}` survived the merge unchanged"
        );
    }

    let spent = stale(
        CASE,
        store
            .set_setting(
                rung,
                SettingKey::UpstreamHops,
                json!(1),
                Some(project.updated_at),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        spent, written,
        "{CASE}: the CAS is on project.updated_at, which the merge advanced"
    );

    let cleared = applied(
        CASE,
        store
            .clear_setting(rung, SettingKey::UpstreamHops, written.updated_at)
            .await
            .expect(CASE),
    );
    assert_eq!(cleared.value, None, "{CASE}: a clear answers with no value");
    assert_eq!(
        settings_map(
            CASE,
            &store
                .project(ids::PROJECT_HTUI)
                .await
                .expect(CASE)
                .unwrap_or_else(|| panic!("{CASE}: the project survives the clear"))
                .settings,
        ),
        before,
        "{CASE}: the clear took the one key it wrote and left the document as it found it"
    );
    assert_eq!(
        store
            .setting(rung, SettingKey::UpstreamHops)
            .await
            .expect(CASE)
            .map(|row| row.value),
        Some(None),
        "{CASE}: a row that exists without the key answers Some(value: None)"
    );

    let unknown = store
        .setting(
            SettingRung::Project(ProjectId::new()),
            SettingKey::UpstreamHops,
        )
        .await
        .expect(CASE);
    assert!(
        unknown.is_none(),
        "{CASE}: a rung whose row is absent answers None, got {unknown:?}"
    );
    let unknown_write = store
        .set_setting(
            SettingRung::Project(ProjectId::new()),
            SettingKey::UpstreamHops,
            json!(1),
            Some(project.updated_at),
        )
        .await;
    assert!(
        matches!(
            unknown_write,
            Err(StoreError::NotFound {
                entity: "project",
                ..
            })
        ),
        "{CASE}: an unknown project is NotFound, got {unknown_write:?}"
    );
}

/// The `Phase` rung is one `INTEGER` column, so it accepts one key and caps where the column does
/// (flag C). The value is read back through [`WriteStore::phases`] as well as through
/// [`WriteStore::setting`], because the editor and the resolver read it from different places.
pub(super) async fn settings_phase_rung_writes_token_budget_only<S: WriteStore>(store: &S) {
    const CASE: &str = "settings_phase_rung_writes_token_budget_only";
    let rung = SettingRung::Phase(ids::PHASE_HTUI_IMPLEMENT);
    let budget_of = |phases: Vec<StepGraphPhase>| {
        phases
            .into_iter()
            .find(|row| row.id == ids::PHASE_HTUI_IMPLEMENT)
            .unwrap_or_else(|| panic!("{CASE}: the fixture phase"))
    };
    let phase = budget_of(store.phases(ids::GRAPH_HTUI_FEAT).await.expect(CASE));
    assert_eq!(
        phase.token_budget, None,
        "{CASE}: the fixture leaves the column NULL"
    );

    let wrong_key = store
        .set_setting(rung, SettingKey::UpstreamHops, json!(1), None)
        .await;
    assert!(
        matches!(wrong_key, Err(StoreError::Constraint(_))),
        "{CASE}: the phase rung accepts token_budget alone, got {wrong_key:?}"
    );
    let no_token = store
        .set_setting(rung, SettingKey::TokenBudget, json!(90_000), None)
        .await;
    assert!(
        matches!(no_token, Err(StoreError::Constraint(_))),
        "{CASE}: `expected: None` on a rung whose row always exists is misuse, got {no_token:?}"
    );
    let too_wide = store
        .set_setting(
            rung,
            SettingKey::TokenBudget,
            json!(i64::from(i32::MAX) + 1),
            Some(phase.updated_at),
        )
        .await;
    assert!(
        matches!(too_wide, Err(StoreError::Constraint(_))),
        "{CASE}: the column is INTEGER, so this rung caps at i32::MAX, got {too_wide:?}"
    );

    let written = applied(
        CASE,
        store
            .set_setting(
                rung,
                SettingKey::TokenBudget,
                json!(90_000),
                Some(phase.updated_at),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(written.value, Some(json!(90_000)), "{CASE}: as stored");
    assert_eq!(
        budget_of(store.phases(ids::GRAPH_HTUI_FEAT).await.expect(CASE)).token_budget,
        Some(90_000),
        "{CASE}: the column the resolver reads carries the number"
    );
    assert_eq!(
        store
            .setting(rung, SettingKey::TokenBudget)
            .await
            .expect(CASE),
        Some(written.clone()),
        "{CASE}: the read-back is the row the write returned"
    );

    let spent = stale(
        CASE,
        store
            .set_setting(
                rung,
                SettingKey::TokenBudget,
                json!(80_000),
                Some(phase.updated_at),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        spent, written,
        "{CASE}: the CAS is on the phase's own updated_at"
    );

    let cleared = applied(
        CASE,
        store
            .clear_setting(rung, SettingKey::TokenBudget, written.updated_at)
            .await
            .expect(CASE),
    );
    assert_eq!(cleared.value, None, "{CASE}: a clear answers with no value");
    assert_eq!(
        budget_of(store.phases(ids::GRAPH_HTUI_FEAT).await.expect(CASE)).token_budget,
        None,
        "{CASE}: the column is NULL again, so the project rung answers"
    );
    assert_eq!(
        store
            .setting(rung, SettingKey::TokenBudget)
            .await
            .expect(CASE)
            .map(|row| row.value),
        Some(None),
        "{CASE}: a phase that exists without a budget answers Some(value: None)"
    );

    let unknown = SettingRung::Phase(PhaseId::new());
    assert!(
        store
            .setting(unknown, SettingKey::TokenBudget)
            .await
            .expect(CASE)
            .is_none(),
        "{CASE}: a phase that does not exist has no setting"
    );
    let unknown_write = store
        .set_setting(
            unknown,
            SettingKey::TokenBudget,
            json!(1),
            Some(written.updated_at),
        )
        .await;
    assert!(
        matches!(
            unknown_write,
            Err(StoreError::NotFound {
                entity: "step_graph_phase",
                ..
            })
        ),
        "{CASE}: an unknown phase is NotFound, got {unknown_write:?}"
    );
}
