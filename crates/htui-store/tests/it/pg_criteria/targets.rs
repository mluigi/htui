//! The `targets` topic of `pg_criteria`.

use super::*;

/// MOD-141 M2 D2: `phase_fk_refused` maps the judge's foreign key by the name Postgres gave
/// it (0003 declared `REFERENCES agent(id)` with no `CONSTRAINT`); a renamed key fails here.
#[tokio::test(flavor = "multi_thread")]
async fn the_judge_agent_foreign_key_has_the_name_the_writer_maps() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let name: String = sqlx::query_scalar(
        "SELECT conname::text FROM pg_constraint \
          WHERE conrelid = 'step_graph_phase'::regclass AND contype = 'f' \
            AND conkey = ARRAY[(SELECT attnum FROM pg_attribute \
                                 WHERE attrelid = 'step_graph_phase'::regclass \
                                   AND attname = 'judge_agent_id')]",
    )
    .fetch_one(&db.pool)
    .await
    .expect("one foreign key on judge_agent_id");
    assert_eq!(name, "step_graph_phase_judge_agent_id_fkey");
    db.drop_db().await;
}

/// MOD-147 V3: the two inherent listers read through membership, so neither lists a scope row:
/// `workspaces()` gives Platform its two member projects and Graphics its one, and `projects`
/// over a workspace's scope answers its members only, while the scope row is still a `project`.
#[tokio::test]
async fn workspaces_and_projects_never_list_a_scope_row() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let scope_rows = [ids::PROJECT_SCOPE_PLATFORM, ids::PROJECT_SCOPE_GRAPHICS];
    let workspaces = db.store.workspaces().await.expect("workspaces");
    for workspace in &workspaces {
        assert!(
            workspace
                .projects
                .iter()
                .all(|project| !scope_rows.contains(&project.project_id)
                    && !project.slug.starts_with('@')),
            "`{}` lists no scope row: {:?}",
            workspace.slug,
            workspace.projects
        );
        let scope = htui_core::model::Scope::from_workspace(workspace);
        let listed = db.store.projects(&scope).await.expect("projects");
        assert!(
            listed
                .iter()
                .all(|project| !scope_rows.contains(&project.project_id)),
            "`{}`'s scope lists no scope row: {listed:?}",
            workspace.slug
        );
    }
    let platform = workspaces
        .iter()
        .find(|ws| ws.workspace_id == ids::WORKSPACE_PLATFORM)
        .expect("Platform");
    assert_eq!(
        platform
            .projects
            .iter()
            .map(|project| project.project_id)
            .collect::<Vec<_>>(),
        [ids::PROJECT_HTUI, ids::PROJECT_AGY],
        "Platform's members, and nothing else"
    );
    // Asked about the scope row directly, `projects` still answers members only: it reads
    // through `workspace_project`, and the scope row is never a member.
    let asked = htui_core::model::Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![
            ids::PROJECT_HTUI,
            ids::PROJECT_AGY,
            ids::PROJECT_SCOPE_PLATFORM,
        ],
    };
    assert_eq!(
        db.store
            .projects(&asked)
            .await
            .expect("projects")
            .iter()
            .map(|project| project.project_id)
            .collect::<Vec<_>>(),
        [ids::PROJECT_HTUI, ids::PROJECT_AGY],
        "a scope naming the scope row still lists Platform's members only"
    );
    for (workspace, scope) in [
        (ids::WORKSPACE_PLATFORM, ids::PROJECT_SCOPE_PLATFORM),
        (ids::WORKSPACE_GRAPHICS, ids::PROJECT_SCOPE_GRAPHICS),
    ] {
        let row = db
            .store
            .project(scope)
            .await
            .expect("project")
            .expect("the scope row is a project");
        assert_eq!(row.owner_workspace_id, Some(workspace));
        assert_eq!(
            db.store
                .scope_project(workspace)
                .await
                .expect("scope_project"),
            Some(scope)
        );
    }

    db.drop_db().await;
}

/// MOD-147 D2 (the `document_versions_do_not_collide_under_contention` pattern): two writers
/// arriving together at one `(project, kind)` owner document get consecutive versions, never the
/// same one. `write_owner_document` takes the project row `FOR NO KEY UPDATE` before its
/// `COALESCE(MAX(version), 0) + 1`; without it both read `MAX = 0` and the second insert hits
/// `uq_document_owner_kind_version`.
#[tokio::test(flavor = "multi_thread")]
async fn owner_document_versions_do_not_collide_under_contention() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let left = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let right = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("third pool")
        .store;

    let goals = |title: &str| htui_core::model::NewOwnerDocument {
        id: htui_core::model::DocumentId::new(),
        project_id: ids::PROJECT_SCOPE_PLATFORM,
        kind: "goals".to_owned(),
        title: title.to_owned(),
        body: String::new(),
        created_by: ids::USER,
        created_at: Utc::now(),
    };

    let (one, two) = tokio::join!(
        left.write_owner_document(goals("Left")),
        right.write_owner_document(goals("Right")),
    );
    let mut versions = [
        one.expect("the first write must not fail").version,
        two.expect("the second write must not fail").version,
    ];
    versions.sort_unstable();
    assert_eq!(versions, [1, 2], "never 1 twice");

    let stored: Vec<i32> = sqlx::query_scalar(
        "SELECT version FROM document WHERE project_id = $1 AND item_id IS NULL \
         AND kind = 'goals' ORDER BY version",
    )
    .bind(ids::PROJECT_SCOPE_PLATFORM.as_uuid())
    .fetch_all(&db.pool)
    .await
    .expect("read the versions back");
    assert_eq!(stored, [1, 2], "and the table agrees: no gap, no repeat");
    assert_eq!(
        db.store
            .owner_documents(ids::PROJECT_SCOPE_PLATFORM)
            .await
            .expect("owner_documents")
            .iter()
            .map(|doc| doc.version)
            .collect::<Vec<_>>(),
        [1, 2]
    );

    db.drop_db().await;
}

/// MOD-147 M1 R1 (L3): a workspace whose scope row is missing — a rename that raced the bootstrap,
/// or a row deleted by hand — gets it back on its next slug or name edit, in the edit's own
/// transaction: the scope-row `UPDATE` matches nothing, so `insert_scope_row` runs instead and the
/// row carries the new `@<slug>` and name, with its `WS` seed.
#[tokio::test]
async fn workspace_rename_restores_a_missing_scope_row() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let created = db
        .store
        .create_workspace(NewWorkspace {
            id: WorkspaceId::new(),
            slug: "healer".to_owned(),
            name: "Healer".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the create lands");
    sqlx::query("DELETE FROM project WHERE owner_workspace_id = $1")
        .bind(created.id.as_uuid())
        .execute(&db.pool)
        .await
        .expect("drop the scope row by hand");
    assert_eq!(
        db.store
            .scope_project(created.id)
            .await
            .expect("scope_project"),
        None,
        "the scope row is gone"
    );

    let CasOutcome::Applied(renamed) = db
        .store
        .update_workspace(
            created.id,
            created.updated_at,
            WorkspacePatch {
                slug: Some("mended".to_owned()),
                name: Some("Mended".to_owned()),
                ..WorkspacePatch::default()
            },
        )
        .await
        .expect("the rename lands")
    else {
        panic!("the rename applies");
    };
    assert_eq!(renamed.slug, "mended");

    let scope = db
        .store
        .scope_project(created.id)
        .await
        .expect("scope_project")
        .expect("the rename put the scope row back");
    let row = db
        .store
        .project(scope)
        .await
        .expect("project")
        .expect("the scope row is a project");
    assert_eq!(
        (row.slug.as_str(), row.name.as_str(), row.owner_workspace_id),
        ("@mended", "Mended", Some(created.id)),
        "the restored scope row follows the new slug and name"
    );
    assert_eq!(
        db.store
            .item_kinds(scope)
            .await
            .expect("item_kinds")
            .iter()
            .map(|kind| kind.prefix.as_str())
            .collect::<Vec<_>>(),
        ["WS"],
        "with its `WS` seed"
    );

    db.drop_db().await;
}

/// MOD-130 M1 T4 (D14, P8): a target a run references is never deleted. The run is planted with
/// `target_id` and `target_source = 'item'` through SQL (M2 writes them); `delete_target` answers
/// `target_has_runs` before the statement, so no `23503`/`23001` reaches the caller, and the row
/// stays.
#[tokio::test(flavor = "multi_thread")]
async fn delete_target_refuses_one_with_run_history() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let target = db
        .store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "history docker".to_owned(),
            kind: TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("create a target");
    let run = db
        .store
        .create_run(race_run(ids::HTUI_ANA_2))
        .await
        .expect("queue a graph run");
    sqlx::query("UPDATE run SET target_id = $1, target_source = 'item' WHERE id = $2")
        .bind(target.id.as_uuid())
        .bind(run.id.as_uuid())
        .execute(&db.pool)
        .await
        .expect("plant the run's target");

    match db.store.delete_target(target.id).await {
        Err(htui_core::store::StoreError::Constraint(sentence)) => {
            assert_eq!(sentence, target_has_runs("history docker", 1));
        }
        other => panic!("a target with run history is refused, got {other:?}"),
    }
    assert_eq!(
        db.store.target(target.id).await.expect("the row stays"),
        target,
        "the refusal deleted nothing"
    );
    db.drop_db().await;
}

/// MOD-130 M1 T4 (blueprint B7): a level setter that waits behind a retire holding the target's
/// row lock sees the retire, and answers `target_retired` rather than naming a retired target.
#[tokio::test(flavor = "multi_thread")]
async fn a_level_set_behind_a_retire_is_refused() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let target = db
        .store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "racing docker".to_owned(),
            kind: TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("create a target");
    let project = db
        .store
        .project(ids::PROJECT_HTUI)
        .await
        .expect("project")
        .expect("the fixture holds htui");

    // The retire's transaction, held open with the row locked as `retire_target` locks it.
    let mut retire = PgConnection::connect(&db.url)
        .await
        .expect("the retiring connection");
    sqlx::query("BEGIN")
        .execute(&mut retire)
        .await
        .expect("begin");
    sqlx::query("SELECT 1 FROM target WHERE id = $1 FOR UPDATE")
        .bind(target.id.as_uuid())
        .execute(&mut retire)
        .await
        .expect("lock the target");
    sqlx::query("UPDATE target SET retired_at = now() WHERE id = $1")
        .bind(target.id.as_uuid())
        .execute(&mut retire)
        .await
        .expect("retire it");

    let setter = {
        let store = db.store.clone();
        tokio::spawn(async move {
            store
                .set_project_target(project.id, project.updated_at, Some(target.id))
                .await
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !setter.is_finished(),
        "the setter waits on the retire's row lock"
    );
    sqlx::query("COMMIT")
        .execute(&mut retire)
        .await
        .expect("commit the retire");

    match setter.await.expect("the setter task") {
        Err(htui_core::store::StoreError::Constraint(sentence)) => {
            assert_eq!(sentence, target_retired("racing docker"));
        }
        other => panic!("a set behind a retire is refused, got {other:?}"),
    }
    assert_eq!(
        db.store
            .project(ids::PROJECT_HTUI)
            .await
            .expect("project")
            .expect("htui"),
        project,
        "the refused set wrote nothing"
    );
    db.drop_db().await;
}

/// MOD-130 M2 R1 F2: `create_run` behind a retire or a delete holding the target's row lock.
/// Opens the racing transaction, locks the target as `retire_target` and `delete_target` lock
/// it, runs `statement` on it, spawns a `create_run` naming the target, checks it waits, commits,
/// and answers what `create_run` answered, after checking it wrote no run.
async fn create_run_behind(
    db: &common::TestDb,
    target: TargetId,
    statement: &str,
) -> htui_core::store::Result<htui_core::model::Run> {
    let runs_before = db.store.runs(ids::HTUI_ANA_2).await.expect("runs").len();
    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("the racing connection");
    sqlx::query("BEGIN")
        .execute(&mut racer)
        .await
        .expect("begin");
    sqlx::query("SELECT 1 FROM target WHERE id = $1 FOR UPDATE")
        .bind(target.as_uuid())
        .execute(&mut racer)
        .await
        .expect("lock the target");
    sqlx::query(AssertSqlSafe(statement.to_owned()))
        .bind(target.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racing statement");

    let creator = {
        let store = db.store.clone();
        let new = NewRun {
            target: Some(htui_core::model::ResolvedTarget {
                target,
                source: htui_core::model::TargetSource::Item,
            }),
            ..race_run(ids::HTUI_ANA_2)
        };
        tokio::spawn(async move { store.create_run(new).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !creator.is_finished(),
        "create_run waits on the target's row lock ({statement})"
    );
    sqlx::query("COMMIT")
        .execute(&mut racer)
        .await
        .expect("commit the race");
    racer.close().await.expect("close the racing connection");

    let answer = creator.await.expect("the create_run task");
    assert_eq!(
        db.store.runs(ids::HTUI_ANA_2).await.expect("runs").len(),
        runs_before,
        "a refused create_run writes no run ({statement})"
    );
    answer
}

/// MOD-130 M2 R1 F2 (P8): a `create_run` that waits behind a retire holding the target's row
/// lock sees the retire, and answers `target_retired`; no run is written.
#[tokio::test(flavor = "multi_thread")]
async fn a_create_run_behind_a_retire_is_refused() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let target = db
        .store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "racing run docker".to_owned(),
            kind: TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("create a target");

    match create_run_behind(
        &db,
        target.id,
        "UPDATE target SET retired_at = now() WHERE id = $1",
    )
    .await
    {
        Err(htui_core::store::StoreError::Constraint(sentence)) => {
            assert_eq!(sentence, target_retired("racing run docker"));
        }
        other => panic!("a create_run behind a retire is refused, got {other:?}"),
    }
    db.drop_db().await;
}

/// MOD-130 M2 R1 F2 (P8): a `create_run` that waits behind a delete holding the target's row
/// lock sees no row, and answers `references_no_row("run.target_id", ..)`, never a raw `23503`;
/// no run is written.
#[tokio::test(flavor = "multi_thread")]
async fn a_create_run_behind_a_delete_is_refused() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let target = db
        .store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "deleted run docker".to_owned(),
            kind: TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("create a target");

    match create_run_behind(&db, target.id, "DELETE FROM target WHERE id = $1").await {
        Err(htui_core::store::StoreError::Constraint(sentence)) => {
            assert_eq!(
                sentence,
                htui_core::store::references_no_row("run.target_id", target.id, "target")
            );
        }
        other => panic!("a create_run behind a delete is refused, got {other:?}"),
    }
    db.drop_db().await;
}

/// MOD-130 M1 R1 (blueprint B7): an item writer naming a target reads it `FOR SHARE`, so an
/// `update_item` or a `mint_item` that waits behind a retire holding the target's row lock sees
/// the retire and answers `target_retired`, never storing a retired target.
#[tokio::test(flavor = "multi_thread")]
async fn an_item_write_behind_a_retire_is_refused() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let kind = race_kind(&db.pool).await;
    let before = db
        .store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("read must not fail")
        .expect("the fixture item exists");
    let (edited, version) = (before.id, before.version);

    for writer in ["update_item", "mint_item"] {
        let name = format!("racing {writer}");
        let target = db
            .store
            .create_target(NewTarget {
                id: TargetId::new(),
                name: name.clone(),
                kind: TargetKind::Docker,
                locator: serde_json::json!({}),
            })
            .await
            .expect("create a target");

        // The retire's transaction, held open with the row locked as `retire_target` locks it.
        let mut retire = PgConnection::connect(&db.url)
            .await
            .expect("the retiring connection");
        sqlx::query("BEGIN")
            .execute(&mut retire)
            .await
            .expect("begin");
        sqlx::query("SELECT 1 FROM target WHERE id = $1 FOR UPDATE")
            .bind(target.id.as_uuid())
            .execute(&mut retire)
            .await
            .expect("lock the target");
        sqlx::query("UPDATE target SET retired_at = now() WHERE id = $1")
            .bind(target.id.as_uuid())
            .execute(&mut retire)
            .await
            .expect("retire it");

        let store = db.store.clone();
        let item = ItemId::new();
        let write = tokio::spawn(async move {
            if writer == "update_item" {
                store
                    .update_item(
                        edited,
                        version,
                        ItemPatch {
                            target_id: Some(Some(target.id)),
                            author_id: ids::USER,
                            box_id: Some(ids::BOX),
                            reason: "pinned".to_owned(),
                            ..ItemPatch::default()
                        },
                    )
                    .await
                    .map(|_| ())
            } else {
                store
                    .mint_item(NewItem {
                        id: item,
                        target_id: Some(target.id),
                        ..race_item(kind, "racing mint")
                    })
                    .await
                    .map(|_| ())
            }
        });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            !write.is_finished(),
            "the {writer} waits on the retire's row lock"
        );
        sqlx::query("COMMIT")
            .execute(&mut retire)
            .await
            .expect("commit the retire");

        match write.await.expect("the writer task") {
            Err(htui_core::store::StoreError::Constraint(sentence)) => {
                assert_eq!(sentence, target_retired(&name), "{writer}");
            }
            other => panic!("an {writer} behind a retire is refused, got {other:?}"),
        }
        let pinned: i64 = sqlx::query_scalar("SELECT count(*) FROM item WHERE target_id = $1")
            .bind(target.id.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("count the target's items");
        assert_eq!(pinned, 0, "the refused {writer} stored no retired target");
    }
    assert_eq!(
        db.store
            .item(ids::HTUI_ANA_2)
            .await
            .expect("read must not fail")
            .expect("the fixture item exists"),
        before,
        "the refused edit wrote nothing"
    );
    assert_eq!(
        counter(&db.pool, ids::PROJECT_HTUI, RACE_PREFIX).await,
        None,
        "the refused mint spent no key number"
    );
    db.drop_db().await;
}

/// MOD-130 M1 R1 (blueprint B3, refusal 6): a stored container attached again under a second
/// machine is `box_not_a_child_of`, and writes nothing. The conformance case cannot reach this
/// arm: no `WriteStore` verb creates a machine, so the second one is planted.
#[tokio::test(flavor = "multi_thread")]
async fn a_container_attached_under_another_machine_is_refused() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let second = BoxId::new();
    sqlx::query(
        "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version) \
         VALUES ($1, $2, 'second', 'linux', '', 'x86_64', '0.0.0')",
    )
    .bind(second.as_uuid())
    .bind(db.store.this_user().as_uuid())
    .execute(&db.pool)
    .await
    .expect("plant a second machine");
    let target = |name: &str| NewTarget {
        id: TargetId::new(),
        name: name.to_owned(),
        kind: TargetKind::Docker,
        locator: serde_json::json!({}),
    };
    let docker = db
        .store
        .create_target(target("dev docker"))
        .await
        .expect("create");
    let spare = db
        .store
        .create_target(target("spare docker"))
        .await
        .expect("create");
    let child = BoxId::new();
    let attach = |parent: BoxId, target: TargetId| NewChildBox {
        id: child,
        parent,
        hostname: "dev-rust".to_owned(),
        target,
    };
    db.store
        .attach_child_box(attach(ids::BOX, docker.id))
        .await
        .expect("attach under the fixture machine");
    let before = db.store.boxes().await.expect("boxes");

    for target in [docker.id, spare.id] {
        match db.store.attach_child_box(attach(second, target)).await {
            Err(htui_core::store::StoreError::Constraint(sentence)) => {
                assert_eq!(sentence, box_not_a_child_of(child, second));
            }
            other => panic!("a container under another machine is refused, got {other:?}"),
        }
    }
    assert_eq!(
        db.store.boxes().await.expect("boxes"),
        before,
        "nothing written"
    );
    assert_eq!(
        db.store.target(spare.id).await.expect("read"),
        spare,
        "the spare target stays unbound"
    );
    db.drop_db().await;
}

/// MOD-130 M2 P4: the worker's `target_binding` on Postgres answers the target row, the child box
/// its `box_id` names, and the machine that child runs on; an unbound target has neither box, and
/// an unknown id is `None`. There is no `WorkerStore` conformance path (C12), so it is pinned here.
#[tokio::test(flavor = "multi_thread")]
async fn worker_target_binding_reads_the_target_its_box_and_its_machine() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let docker = db
        .store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "bound docker".to_owned(),
            kind: TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("create");
    let child = BoxId::new();
    db.store
        .attach_child_box(NewChildBox {
            id: child,
            parent: ids::BOX,
            hostname: "dev-rust".to_owned(),
            target: docker.id,
        })
        .await
        .expect("attach under the fixture machine");

    let binding = htui_core::store::WorkerStore::target_binding(&db.store, docker.id)
        .await
        .expect("read must not fail")
        .expect("the target exists");
    assert_eq!(
        binding.target,
        db.store.target(docker.id).await.expect("the target row"),
        "the target row, as the read store has it"
    );
    let bound = binding.bound.expect("the child box is read");
    assert_eq!(bound.id, child);
    assert_eq!(
        Some(bound),
        db.store.box_row(child).await.expect("the child row"),
        "the bound row is the box row"
    );
    assert_eq!(
        binding.host,
        db.store.box_row(ids::BOX).await.expect("the machine row"),
        "a container's host is its parent machine"
    );
    assert!(binding.host.is_some(), "the fixture machine exists");

    let spare = db
        .store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "spare ssh".to_owned(),
            kind: TargetKind::Ssh,
            locator: serde_json::json!({}),
        })
        .await
        .expect("create");
    let unbound = htui_core::store::WorkerStore::target_binding(&db.store, spare.id)
        .await
        .expect("read must not fail")
        .expect("the target exists");
    assert_eq!(unbound.target, spare);
    assert_eq!(
        (unbound.bound, unbound.host),
        (None, None),
        "an unbound target"
    );

    let local =
        htui_core::store::WorkerStore::target_binding(&db.store, htui_core::seed::LOCAL_TARGET_ID)
            .await
            .expect("read must not fail")
            .expect("the seeded local target exists");
    assert_eq!(local.target.kind, TargetKind::Local);
    assert_eq!(
        (local.bound, local.host),
        (None, None),
        "local binds no box"
    );

    assert_eq!(
        htui_core::store::WorkerStore::target_binding(&db.store, TargetId::new())
            .await
            .expect("read must not fail"),
        None,
        "an unknown id"
    );
    db.drop_db().await;
}

/// MOD-130 M2 P4: the worker's `scope_project` on Postgres answers as the `ReadStore` one: a
/// workspace's scope row, and `None` for an unknown workspace.
#[tokio::test(flavor = "multi_thread")]
async fn worker_scope_project_answers_as_the_read_store() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let workspace = db
        .store
        .create_workspace(NewWorkspace {
            id: WorkspaceId::new(),
            slug: "scoped".to_owned(),
            name: "Scoped".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the workspace is created")
        .id;
    for id in [workspace, WorkspaceId::new()] {
        assert_eq!(
            htui_core::store::WorkerStore::scope_project(&db.store, id)
                .await
                .expect("read must not fail"),
            db.store
                .scope_project(id)
                .await
                .expect("read must not fail"),
            "workspace {id}"
        );
    }
    assert!(
        htui_core::store::WorkerStore::scope_project(&db.store, workspace)
            .await
            .expect("read must not fail")
            .is_some(),
        "a workspace has its scope row"
    );
    db.drop_db().await;
}

/// MOD-43 M1 (P2, P4): a second registered machine gets its own `local` row from `box_target`,
/// under its hostname suffixed with the first 8 hex of its id when a docker target already
/// holds the hostname, and the same row on a later ask; `box_choices` lists it with the executor
/// `edit_box` set. The Memory half is `mem.rs`'s
/// `box_target_and_box_choices_see_a_second_machine_in_memory`.
#[tokio::test(flavor = "multi_thread")]
async fn box_target_and_box_choices_see_another_machine() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let other = b.this_box();
    let row = db
        .store
        .boxes()
        .await
        .expect("A lists the boxes")
        .into_iter()
        .find(|record| record.row.id == other)
        .expect("B's box is one of this user's")
        .row;
    db.store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: row.hostname.chars().take(64).collect(),
            kind: TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("a docker target named like B's hostname");

    let bound = db
        .store
        .box_target(other)
        .await
        .expect("A asks for B's local target");
    let hex = other.as_uuid().simple().to_string();
    let host: String = row.hostname.chars().take(53).collect();
    assert_eq!(
        (bound.kind, bound.box_id, bound.name.clone()),
        (
            TargetKind::Local,
            Some(other),
            format!("{host} ({})", &hex[..8])
        ),
        "B's own local row, its taken hostname suffixed with its id"
    );
    assert_eq!(
        b.box_target(other).await.expect("B asks for it too"),
        bound,
        "the same row on a later ask, from either box"
    );
    let here = db
        .store
        .box_target(db.store.this_box())
        .await
        .expect("A's own local target");
    assert_ne!(here.id, bound.id, "one row per machine");
    let locals: i64 = sqlx::query_scalar("SELECT count(*) FROM target WHERE kind = 'local'")
        .fetch_one(&db.pool)
        .await
        .expect("count the local targets");
    assert_eq!(locals, 3, "the seeded row, A's and B's");

    let edited = db
        .store
        .edit_box(
            other,
            row.edit_version,
            htui_core::model::BoxEdit {
                executor: Some(htui_core::model::Executor::Worker),
                ..htui_core::model::BoxEdit::default()
            },
        )
        .await
        .expect("set B's executor");
    assert!(matches!(edited, CasOutcome::Applied(_)), "{edited:?}");
    let choices = db
        .store
        .box_choices(ids::HTUI_ANA_2)
        .await
        .expect("the box choices");
    let listed: Vec<_> = choices
        .boxes
        .iter()
        .map(|choice| (choice.box_id, choice.executor.clone()))
        .collect();
    assert!(
        listed.contains(&(other, htui_core::model::Executor::Worker))
            && listed.contains(&(db.store.this_box(), htui_core::model::Executor::Tui)),
        "both machines, B with the executor edit_box set, got {listed:?}"
    );
    assert!(
        choices
            .boxes
            .windows(2)
            .all(|pair| pair[0].hostname.as_bytes() <= pair[1].hostname.as_bytes()),
        "by hostname bytes"
    );
    assert!(
        choices
            .boxes
            .iter()
            .all(|choice| choices.at >= choice.last_seen_at),
        "at is the database clock, not before any last_seen_at"
    );

    // MOD-43 M1 R1a: the item's primary repo, checked out nowhere. B names it; A, this box, is
    // never asked (its isolator answers a local run). A checkout on B empties the list.
    let project = db
        .store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("read the item")
        .expect("the item exists")
        .project_id;
    let core = db
        .store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: project,
            name: "m43-core".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("a primary repo");
    let no_checkout = async || -> Vec<(BoxId, Vec<String>)> {
        db.store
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
        found.contains(&(other, vec!["m43-core".to_owned()]))
            && found.contains(&(db.store.this_box(), Vec::new())),
        "B has no checkout of the primary; A is not asked: {found:?}"
    );
    db.store
        .upsert_repo_box_path(&htui_core::model::RepoBoxPath {
            repo_id: core.id,
            box_id: other,
            local_path: "/src/m43-core".to_owned(),
            updated_at: Utc::now(),
        })
        .await
        .expect("a checkout on B");
    assert!(
        no_checkout()
            .await
            .iter()
            .all(|(_, repos)| repos.is_empty()),
        "a checkout on B empties the list"
    );
    db.drop_db().await;
}

/// MOD-43 M1 R1a (P2): two machines of one hostname asking at once. A's first ask holds the plain
/// name uncommitted, so B's ask reads it free and its insert waits on A's row; once A commits,
/// B's insert hits `uq_target_name` and is retried once under the suffixed name, as `MemStore`
/// picks it, instead of failing `target_name_taken`.
#[tokio::test(flavor = "multi_thread")]
async fn box_target_retries_a_name_a_concurrent_first_ask_took() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let here = db.store.this_box();
    let other = b.this_box();
    let hostname = db
        .store
        .boxes()
        .await
        .expect("A lists the boxes")
        .into_iter()
        .find(|record| record.row.id == other)
        .expect("B's box is one of this user's")
        .row
        .hostname;
    let [plain, suffixed] = htui_core::model::box_target_names(&hostname, other);

    let mut holder = db.pool.begin().await.expect("A's first ask begins");
    sqlx::query("INSERT INTO target (name, kind, box_id) VALUES ($1, 'local', $2)")
        .bind(&plain)
        .bind(here.as_uuid())
        .execute(&mut *holder)
        .await
        .expect("A's local row under the plain name, not committed");
    let asking = tokio::spawn(async move { b.box_target(other).await });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
              WHERE datname = current_database() AND wait_event_type = 'Lock'
                AND query LIKE '%INSERT INTO target%'",
        )
        .fetch_one(&db.pool)
        .await
        .expect("read the waiting backends");
        if waiting > 0 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "B's insert never waited on A's row"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    holder.commit().await.expect("A's first ask commits");

    let bound = asking
        .await
        .expect("B's ask does not panic")
        .expect("B's ask takes the suffixed name");
    assert_eq!(
        (bound.kind, bound.box_id, bound.name),
        (TargetKind::Local, Some(other), suffixed),
        "the plain name lost the race, so the suffixed one is taken"
    );
    db.drop_db().await;
}
