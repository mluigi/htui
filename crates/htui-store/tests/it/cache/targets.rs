//! The `targets` topic of `cache`.

use super::*;

/// MOD-147 (plan D1, D2): a scope row mirrors like any project once the refresher is given it —
/// its row with `owner_workspace_id`, its `WS` kind, an item minted on it and its owner documents —
/// and the mirror answers `scope_project`, `owner_documents` and `items` as Postgres does, while
/// `document(owner)` stays `None` and `workspaces()` still lists no scope row.
#[tokio::test]
async fn a_scope_row_mirrors_its_kinds_items_and_owner_documents() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    let scope = ids::PROJECT_SCOPE_PLATFORM;

    let item = db
        .store
        .mint_item(htui_core::model::NewItem {
            id: htui_core::model::ItemId::new(),
            project_id: scope,
            kind_id: ids::KIND_SCOPE_PLATFORM_WS,
            title: "Spans the workspace".to_owned(),
            body: String::new(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("mint WS-1 on the scope row");
    assert_eq!(item.key, "WS-1");
    let owner = db
        .store
        .write_owner_document(htui_core::model::NewOwnerDocument {
            id: DocumentId::new(),
            project_id: scope,
            kind: "goals".to_owned(),
            title: "Goals".to_owned(),
            body: "Ship it.".to_owned(),
            created_by: ids::USER,
            created_at: Utc::now(),
        })
        .await
        .expect("write an owner document on the scope row");

    let mut projects = all_projects();
    projects.push(scope);
    run_pass(&db.pool, &cache, &projects, &settings(&db, 20))
        .await
        .expect("one pass over the demo projects and the scope row");

    assert_eq!(
        cache
            .scope_project(ids::WORKSPACE_PLATFORM)
            .await
            .expect("cache scope_project"),
        Some(scope),
        "the mirror names Platform's scope row"
    );
    let mirrored = cache
        .project(scope)
        .await
        .expect("cache project")
        .expect("the scope row is mirrored");
    assert_eq!(mirrored.owner_workspace_id, Some(ids::WORKSPACE_PLATFORM));
    assert_eq!(
        Some(mirrored),
        db.store.project(scope).await.expect("pg project"),
        "the two backends project the scope row alike"
    );
    let mirrored_docs = cache
        .owner_documents(scope)
        .await
        .expect("cache owner_documents");
    assert_eq!(
        mirrored_docs,
        db.store
            .owner_documents(scope)
            .await
            .expect("pg owner_documents"),
        "owner documents come off the mirror as Postgres has them"
    );
    assert_eq!(
        mirrored_docs.iter().map(|doc| doc.id).collect::<Vec<_>>(),
        [owner.id]
    );
    assert_eq!(
        cache.document(owner.id).await.expect("cache document"),
        None,
        "an owner document is never an item document"
    );
    let kinds: Vec<String> =
        sqlx::query_scalar("SELECT prefix FROM item_kind WHERE project_id = ?")
            .bind(scope.as_uuid().to_string())
            .fetch_all(cache.pool())
            .await
            .expect("read the mirrored kinds");
    assert_eq!(kinds, ["WS"], "the scope row's one kind is mirrored");
    let scope_items = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![scope],
    };
    let items = cache
        .items(&scope_items, &ItemFilter::default())
        .await
        .expect("cache items");
    assert_eq!(
        items.iter().map(|row| row.key.as_str()).collect::<Vec<_>>(),
        ["WS-1"],
        "the scope row's item is mirrored"
    );
    let platform = cache
        .workspaces()
        .await
        .expect("cache workspaces")
        .into_iter()
        .find(|ws| ws.workspace_id == ids::WORKSPACE_PLATFORM)
        .expect("Platform is mirrored");
    assert!(
        platform
            .projects
            .iter()
            .all(|project| project.project_id != scope),
        "the mirror's workspaces() lists no scope row: {:?}",
        platform.projects
    );
    let asked = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY, scope],
    };
    let listed = cache.projects(&asked).await.expect("cache projects");
    assert_eq!(
        listed
            .iter()
            .map(|project| project.project_id)
            .collect::<Vec<_>>(),
        [ids::PROJECT_HTUI, ids::PROJECT_AGY],
        "the mirror's projects() over a scope naming the scope row lists members only"
    );
    assert_eq!(
        listed,
        db.store.projects(&asked).await.expect("pg projects"),
        "the two backends list a scope's projects alike"
    );

    teardown(db, &[&cache]).await;
}

/// MOD-149 plan D10: `cache_migrations/0012_requirement_keys.sql` mirrors the stored key, the
/// nullable `number`, `refines_id` and `child_number`, so the mirror's requirement reads equal
/// Postgres's: a workspace's `W-ORCH-1`, its nested `W-ORCH-1.1` (no number) and `htui`'s
/// cross-owner `R-ENT-3`, in D6's list order. `all_projects` lists no scope row, so the pass adds
/// Platform's.
#[tokio::test]
async fn the_0012_requirement_refinements_reach_the_mirror() {
    use htui_core::model::{NewRequirement, NewRequirementArea, Priority, RequirementAreaId};
    use htui_core::model::{RequirementFilter, RequirementId};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let new = |body: &str, refines_id: Option<RequirementId>| NewRequirement {
        id: RequirementId::new(),
        body: body.to_owned(),
        rationale: String::new(),
        priority: Priority::Must,
        created_by: ids::USER,
        box_id: None,
        refines_id,
    };
    let area = db
        .store
        .create_requirement_area(NewRequirementArea {
            id: RequirementAreaId::new(),
            project_id: ids::PROJECT_SCOPE_PLATFORM,
            code: "ORCH".to_owned(),
            title: "Orchestration".to_owned(),
            description: String::new(),
            position: 1,
        })
        .await
        .expect("an area in Platform's scope row");
    let workspace = db
        .store
        .mint_requirement(area.id, new("The workspace runs every member.", None))
        .await
        .expect("mint W-ORCH-1");
    let nested = db
        .store
        .mint_requirement(area.id, new("One member at a time.", Some(workspace.id)))
        .await
        .expect("mint W-ORCH-1.1");
    let cross = db
        .store
        .mint_requirement(
            ids::AREA_ENT,
            new("htui runs its share.", Some(workspace.id)),
        )
        .await
        .expect("mint htui's R-ENT-3");
    assert_eq!(
        (
            workspace.key.as_str(),
            nested.key.as_str(),
            cross.key.as_str()
        ),
        ("W-ORCH-1", "W-ORCH-1.1", "R-ENT-3"),
        "the keys Postgres stored"
    );

    let cache = open_cache(&db).await;
    let mut projects = all_projects();
    projects.push(ids::PROJECT_SCOPE_PLATFORM);
    run_pass(&db.pool, &cache, &projects, &settings(&db, 20))
        .await
        .expect("the pass");

    for project in [ids::PROJECT_HTUI, ids::PROJECT_SCOPE_PLATFORM] {
        assert_eq!(
            cache
                .requirements(project, &RequirementFilter::default())
                .await
                .expect("cache requirements"),
            db.store
                .requirements(project, &RequirementFilter::default())
                .await
                .expect("pg requirements"),
            "the mirror lists {project}'s requirements as Postgres does"
        );
    }
    let refinements = cache
        .requirement_refinements(workspace.id)
        .await
        .expect("cache requirement_refinements");
    assert_eq!(
        refinements,
        db.store
            .requirement_refinements(workspace.id)
            .await
            .expect("pg requirement_refinements"),
        "the mirror answers W-ORCH-1's refinements as Postgres does"
    );
    assert_eq!(
        refinements
            .iter()
            .map(|row| (row.key.as_str(), row.number, row.child_number))
            .collect::<Vec<_>>(),
        vec![("R-ENT-3", Some(3), None), ("W-ORCH-1.1", None, Some(1))],
        "both refinements, in list order; the nested row has no number"
    );

    teardown(db, &[&cache]).await;
}

/// The value inside a `CasOutcome` that must have applied.
fn applied<T: std::fmt::Debug>(what: &str, outcome: htui_core::store::CasOutcome<T>) -> T {
    match outcome {
        htui_core::store::CasOutcome::Applied(row) => row,
        htui_core::store::CasOutcome::Stale(row) => panic!("{what}: stale, now {row:?}"),
    }
}

/// MOD-130 M1 T5 (D15, P7): a docker target set on a project, an item and a scope row reaches the
/// mirror, and every offline read equals the Postgres one: `targets()`, `target()`, both
/// `project()` rows and `item()`. The scope row rides the pass because the pass names it. The
/// target is bound and probed first, so a non-null `probed_by_box_id` round-trips too (MOD-131
/// M1 F1).
#[tokio::test]
async fn a_refresh_mirrors_targets_and_the_level_columns() {
    use htui_core::model::{EditReason, ItemPatch};
    use htui_core::store::UpdateOutcome;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let docker = db
        .store
        .create_target(docker_target("mirror docker"))
        .await
        .expect("create the docker target");
    db.store
        .attach_child_box(htui_core::model::NewChildBox {
            id: htui_core::model::BoxId::new(),
            parent: ids::BOX,
            hostname: "mirror docker box".to_owned(),
            target: docker.id,
        })
        .await
        .expect("bind the docker target");
    let docker = db
        .store
        .record_target_probe(&htui_core::model::TargetProbe {
            target: docker.id,
            at: Utc::now().trunc_subsecs(6),
            by: ids::BOX,
            outcome: htui_core::model::TargetProbeOutcome::Failed {
                error: "image not pulled".to_owned(),
            },
        })
        .await
        .expect("record a probe of the docker target");
    assert_eq!(
        docker.probed_by,
        Some(ids::BOX),
        "the probe names its prober"
    );
    for project in [ids::PROJECT_AGY, ids::PROJECT_SCOPE_PLATFORM] {
        let row = db
            .store
            .project(project)
            .await
            .expect("pg project")
            .expect("the project exists");
        applied(
            "set_project_target",
            db.store
                .set_project_target(project, row.updated_at, Some(docker.id))
                .await
                .expect("set the project's target"),
        );
    }
    let item = db
        .store
        .item(ids::HTUI_FEAT_1)
        .await
        .expect("pg item")
        .expect("FEAT-1 exists");
    let UpdateOutcome::Updated(item) = db
        .store
        .update_item(
            item.id,
            item.version,
            ItemPatch {
                target_id: Some(Some(docker.id)),
                author_id: ids::USER,
                box_id: Some(ids::BOX),
                reason: EditReason::Edited.as_str().to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("set the item's target")
    else {
        panic!("an edit at the current version lands");
    };
    assert_eq!(item.target_id, Some(docker.id));

    let cache = open_cache(&db).await;
    let mut projects = all_projects();
    projects.push(ids::PROJECT_SCOPE_PLATFORM);
    run_pass(&db.pool, &cache, &projects, &settings(&db, 20))
        .await
        .expect("the pass");

    let pg_targets = db.store.targets().await.expect("pg targets");
    assert_eq!(
        cache.targets().await.expect("cache targets"),
        pg_targets,
        "the mirror lists the targets as Postgres does, local included"
    );
    assert_eq!(pg_targets.len(), 2, "the local target and the docker one");
    assert_eq!(
        cache.target(docker.id).await.expect("cache target"),
        docker,
        "target() reads the docker target, locator included"
    );
    for project in [ids::PROJECT_AGY, ids::PROJECT_SCOPE_PLATFORM] {
        let mirrored = cache
            .project(project)
            .await
            .expect("cache project")
            .expect("the project is mirrored");
        assert_eq!(mirrored.target_id, Some(docker.id), "{project}'s level");
        assert_eq!(
            Some(mirrored),
            db.store.project(project).await.expect("pg project"),
            "the two backends read {project} alike"
        );
    }
    assert_eq!(
        cache
            .project(ids::PROJECT_HTUI)
            .await
            .expect("cache project")
            .map(|p| p.target_id),
        Some(None),
        "a project without a level inherits"
    );
    assert_eq!(
        cache.item(item.id).await.expect("cache item"),
        Some(item.clone()),
        "item() reads the item's target off the mirror"
    );

    let run_columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('run') ORDER BY cid")
            .fetch_all(cache.pool())
            .await
            .expect("list run's columns");
    assert!(
        run_columns.ends_with(&[
            "target_id".to_owned(),
            "target_source".to_owned(),
            "parent_run_id".to_owned(),
            "parent_step_id".to_owned(),
        ]),
        "run carries target_id and target_source, then cache 0015's parent pair (MOD-143 S4), \
         got {run_columns:?}"
    );

    teardown(db, &[&cache]).await;
}

/// MOD-130 M1 T5 (D14, D15): retiring a target hides it from pickers, never from the mirror: the
/// next pass keeps the row with its `retired_at`, as Postgres keeps it.
#[tokio::test]
async fn a_retired_target_stays_in_the_mirror() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let docker = db
        .store
        .create_target(docker_target("to retire"))
        .await
        .expect("create the docker target");
    let cache = open_cache(&db).await;
    let settings = settings(&db, 20);
    run_pass(&db.pool, &cache, &all_projects(), &settings)
        .await
        .expect("the first pass");
    assert_eq!(
        cache.target(docker.id).await.expect("mirrored").retired_at,
        None
    );

    let retired = applied(
        "retire_target",
        db.store
            .retire_target(docker.id, docker.updated_at)
            .await
            .expect("retire the target"),
    );
    assert!(retired.retired_at.is_some(), "Postgres stamps retired_at");
    run_pass(&db.pool, &cache, &all_projects(), &settings)
        .await
        .expect("the pass after the retire");

    assert_eq!(
        cache.target(docker.id).await.expect("still mirrored"),
        retired,
        "the retired target stays, retired_at and updated_at included"
    );
    assert_eq!(
        cache.targets().await.expect("cache targets"),
        db.store.targets().await.expect("pg targets"),
        "targets() still lists it, as Postgres does"
    );

    teardown(db, &[&cache]).await;
}

/// MOD-130 M1 T5 (D14, D15): a target deleted on Postgres leaves the mirror on the next pass, since
/// `target` is a full replace: `target()` answers not found and `targets()` equals Postgres's.
#[tokio::test]
async fn a_deleted_target_leaves_the_mirror() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let docker = db
        .store
        .create_target(docker_target("to delete"))
        .await
        .expect("create the docker target");
    let cache = open_cache(&db).await;
    let settings = settings(&db, 20);
    run_pass(&db.pool, &cache, &all_projects(), &settings)
        .await
        .expect("the first pass");
    assert_eq!(
        cache.target(docker.id).await.expect("mirrored"),
        docker,
        "the target is mirrored first"
    );

    db.store
        .delete_target(docker.id)
        .await
        .expect("delete the unused target");
    run_pass(&db.pool, &cache, &all_projects(), &settings)
        .await
        .expect("the pass after the delete");

    assert!(
        matches!(
            cache.target(docker.id).await,
            Err(StoreError::NotFound {
                entity: "target",
                ..
            })
        ),
        "the deleted target is gone from the mirror"
    );
    assert_eq!(
        cache.targets().await.expect("cache targets"),
        db.store.targets().await.expect("pg targets"),
        "targets() equals Postgres's: the local target alone"
    );
    assert_eq!(mirror_count(cache.pool(), "target").await, 1);

    teardown(db, &[&cache]).await;
}

// ------------------------------------------------------------------------------------------------
// MOD-145 / MOD-106 (cache 0018): the mirror's repo carries vcs, a NULL branch and archived_at
// ------------------------------------------------------------------------------------------------

/// MOD-145 P6: a folder and an archived repo reach the mirror with their `vcs`, a folder's `NULL`
/// branch and the archive's `archived_at`; a live git repo keeps its branch and no archive.
#[tokio::test]
async fn a_folder_and_an_archived_repo_mirror_their_kind_and_archive() {
    use htui_core::model::{NewRepo, RepoId, Vcs};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let store = &db.store;
    let repo = |name: &str, vcs: Vcs| NewRepo {
        id: RepoId::new(),
        project_id: ids::PROJECT_HTUI,
        name: name.to_owned(),
        vcs,
        remote_url: None,
        default_branch: vcs.is_git().then(|| "main".to_owned()),
        is_primary: false,
    };
    store
        .create_repo(repo("core", Vcs::Git))
        .await
        .expect("core");
    store
        .create_repo(repo("notes", Vcs::Folder))
        .await
        .expect("notes");
    let old = store.create_repo(repo("old", Vcs::Git)).await.expect("old");
    store
        .archive_repo(old.id, old.updated_at, None)
        .await
        .expect("archive old");

    let cache = open_cache(&db).await;
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");
    type MirroredRepo = (String, String, Option<String>, Option<i64>, i64);
    let rows: Vec<MirroredRepo> = sqlx::query_as(
        "SELECT name, vcs, default_branch, archived_at, is_primary FROM repo \
          WHERE project_id = ? ORDER BY name",
    )
    .bind(ids::PROJECT_HTUI.as_uuid().to_string())
    .fetch_all(cache.pool())
    .await
    .expect("read the mirrored repos");
    let shape: Vec<(&str, &str, Option<&str>, bool, i64)> = rows
        .iter()
        .map(|(name, vcs, branch, archived, primary)| {
            (
                name.as_str(),
                vcs.as_str(),
                branch.as_deref(),
                archived.is_some(),
                *primary,
            )
        })
        .collect();
    assert_eq!(
        shape,
        vec![
            ("core", "git", Some("main"), false, 1),
            ("notes", "folder", None, false, 0),
            ("old", "git", Some("main"), true, 0),
        ],
        "vcs, a folder's NULL branch and archived_at are mirrored"
    );

    teardown(db, &[&cache]).await;
}

/// MOD-145 P6: `CACHE_MIGRATOR` runs before the `schema_version` check, so cache 0018 applies
/// on a populated 0017 file: `repo` comes back empty in the new shape (nullable
/// `default_branch`, `vcs`, `archived_at`, its index) for the rebuild `schema_version` 60
/// forces to refill. Needs no server and therefore never skips.
#[tokio::test]
async fn cache_0018_applies_over_a_populated_0017_mirror() {
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    let dir = tempfile::tempdir().expect("a temp cache dir");
    let options = SqliteConnectOptions::new()
        .filename(dir.path().join("cache.sqlite"))
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("open the cache file");
    htui_store::CACHE_MIGRATOR
        .run_to(17, &pool)
        .await
        .expect("apply cache 0001 through 0017");
    sqlx::query(
        "INSERT INTO repo (id, project_id, name, default_branch, is_primary, created_at, \
                           updated_at) \
         VALUES ('r1', 'p1', 'core', 'main', 1, 1, 1)",
    )
    .execute(&pool)
    .await
    .expect("insert a 0017 repo");

    htui_store::CACHE_MIGRATOR
        .run(&pool)
        .await
        .expect("cache 0018 applies over a populated 0017 file");

    let column = |name: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (i64, Option<String>)>(
                "SELECT \"notnull\", dflt_value FROM pragma_table_info('repo') WHERE name = ?1",
            )
            .bind(name)
            .fetch_optional(&pool)
            .await
            .unwrap_or_else(|err| panic!("read repo.{name}: {err}"))
        }
    };
    assert_eq!(
        column("default_branch").await,
        Some((0, None)),
        "nullable, no default"
    );
    assert_eq!(
        column("vcs").await,
        Some((1, Some("'git'".to_owned()))),
        "vcs is NOT NULL DEFAULT 'git'"
    );
    assert_eq!(
        column("archived_at").await,
        Some((0, None)),
        "archived_at is nullable"
    );
    let repos: i64 = sqlx::query_scalar("SELECT count(*) FROM repo")
        .fetch_one(&pool)
        .await
        .expect("count repos");
    assert_eq!(repos, 0, "repo is recreated empty; the rebuild refills it");
    let index: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_cache_repo_project'",
    )
    .fetch_one(&pool)
    .await
    .expect("look up the index");
    assert_eq!(index, 1, "idx_cache_repo_project exists");

    pool.close().await;
}
