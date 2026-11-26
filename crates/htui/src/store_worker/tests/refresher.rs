//! The refresher's projects and the htui files a new project, task and component write.

use super::*;

/// MOD-147 M1 R1 (L9): the nil startup scope (`WorkspaceId::default()`, no workspace yet) is
/// never looked up: a store that does hold a scope row under the nil id is not asked, so the
/// refresher follows the scope's own projects and remembers nothing. A real workspace's scope
/// row is still followed, and remembered.
#[tokio::test]
async fn refresher_projects_skips_the_nil_startup_scope() {
    let store = MemStore::demo();
    store
        .create_workspace(htui_core::model::NewWorkspace {
            id: WorkspaceId::default(),
            slug: "nil".to_owned(),
            name: "Nil".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        })
        .await
        .expect("a workspace under the nil id, so a lookup would find a scope row");
    let backend = Backend::memory(store);
    let mut scope_rows = BTreeMap::new();

    let startup = Scope {
        workspace_id: WorkspaceId::default(),
        project_ids: Vec::new(),
    };
    assert_eq!(
        refresher_projects(&backend, &startup, &mut scope_rows).await,
        Vec::<ProjectId>::new(),
        "the nil scope follows nothing"
    );
    assert!(scope_rows.is_empty(), "and remembers nothing");

    let platform = platform_scope(&backend).await;
    let mut expected = platform.project_ids.clone();
    expected.push(ids::PROJECT_SCOPE_PLATFORM);
    assert_eq!(
        refresher_projects(&backend, &platform, &mut scope_rows).await,
        expected
    );
    assert_eq!(
        scope_rows.get(&ids::WORKSPACE_PLATFORM),
        Some(&ids::PROJECT_SCOPE_PLATFORM)
    );
}

/// W-M2: `NewProject`'s own task (`workspace_setup::serve` calling `components::write_files`)
/// and the store loop's inline component writes (`components::serve`) serialize per workspace,
/// leaving `.htui/` matching the final store state.
#[tokio::test]
async fn new_project_task_and_component_write_leave_consistent_htui_files() {
    use htui_core::compose::{COMPOSE_FILE, HTUI_DIR, compose_file, env_file_text, project_env};
    use htui_core::store::{ComponentKindStore as _, ComponentStore as _};

    let Some(_git) = htui_orch::skip_without_git!() else {
        return;
    };
    let backend = demo();
    let folder = tempfile::tempdir().expect("a throwaway workspace folder");
    let canonical = std::fs::canonicalize(folder.path()).expect("the folder resolves");
    let writer = backend.writer().expect("memory writer");
    let this_box = backend
        .box_info()
        .await
        .expect("box info")
        .expect("demo box")
        .box_id;
    let ws = writer
        .create_workspace(htui_core::model::NewWorkspace {
            id: WorkspaceId::new(),
            slug: "worker-race".to_owned(),
            name: "Worker Race".to_owned(),
            description: String::new(),
            created_by: ids::USER,
        })
        .await
        .expect("workspace created");
    writer
        .upsert_workspace_box_path(&htui_core::model::WorkspaceBoxPath {
            workspace_id: ws.id,
            box_id: this_box,
            folder_path: canonical.display().to_string(),
            updated_at: Utc::now(),
        })
        .await
        .expect("folder row written");

    let kinds = writer.component_kinds().await.expect("kinds");
    let pg_kind = kinds
        .iter()
        .find(|kind| kind.slug == "postgres")
        .expect("postgres kind");
    let redis_kind = kinds
        .iter()
        .find(|kind| kind.slug == "redis")
        .expect("redis kind");
    let base_port = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .and_then(|listener| listener.local_addr())
        .expect("ephemeral port")
        .port();
    let db_ports = htui_core::compose::shift_ports(
        &htui_core::compose::default_ports(&pg_kind.spec, &["main".to_owned()]),
        base_port,
    )
    .expect("shifted ports");

    let (tx, mut rx, worker) = detached(backend.clone());
    let StoreReply::ComponentPortsProposed {
        ports: db_ports, ..
    } = round_trip(
        &tx,
        &mut rx,
        StoreRequest::ProposeComponentPorts {
            workspace: ws.id,
            wanted: db_ports,
        },
    )
    .await
    else {
        panic!("expected ComponentPortsProposed");
    };
    let StoreReply::ComponentsChanged(_) = round_trip(
        &tx,
        &mut rx,
        StoreRequest::AddComponent {
            new: Box::new(NewComponent {
                id: ComponentId::new(),
                workspace_id: ws.id,
                project_id: None,
                name: "db".to_owned(),
                kind_id: pg_kind.id,
                version: pg_kind.spec.default_version.clone(),
                containers: vec!["main".to_owned()],
                services: Vec::new(),
                ports: db_ports,
            }),
        },
    )
    .await
    else {
        panic!("expected ComponentsChanged");
    };

    let cache_ports = htui_core::compose::shift_ports(
        &htui_core::compose::default_ports(&redis_kind.spec, &["main".to_owned()]),
        base_port.saturating_add(10),
    )
    .expect("shifted ports");
    let StoreReply::ComponentPortsProposed {
        ports: cache_ports, ..
    } = round_trip(
        &tx,
        &mut rx,
        StoreRequest::ProposeComponentPorts {
            workspace: ws.id,
            wanted: cache_ports,
        },
    )
    .await
    else {
        panic!("expected ComponentPortsProposed");
    };

    tx.send(RequestEnvelope {
        seq: 10,
        origin: Origin::App,
        request: StoreRequest::NewProject {
            workspace: ws.id,
            slug: "api".to_owned(),
            name: "API".to_owned(),
            description: String::new(),
            source: ProjectSource::NewRepo,
        },
    })
    .expect("worker alive");
    tx.send(RequestEnvelope {
        seq: 11,
        origin: Origin::App,
        request: StoreRequest::AddComponent {
            new: Box::new(NewComponent {
                id: ComponentId::new(),
                workspace_id: ws.id,
                project_id: None,
                name: "cache".to_owned(),
                kind_id: redis_kind.id,
                version: redis_kind.spec.default_version.clone(),
                containers: vec!["main".to_owned()],
                services: Vec::new(),
                ports: cache_ports,
            }),
        },
    })
    .expect("worker alive");

    let within = std::time::Duration::from_secs(30);
    let mut replies = Vec::new();
    for _ in 0..2 {
        replies.push(
            tokio::time::timeout(within, rx.recv())
                .await
                .expect("reply in time")
                .expect("worker answers"),
        );
    }
    let project = replies
        .iter()
        .find_map(|env| match &env.reply {
            StoreReply::ProjectCreated { project, .. } if env.seq == 10 => Some(project.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("expected ProjectCreated in {replies:?}"));
    assert!(
        replies
            .iter()
            .any(|env| env.seq == 11 && matches!(env.reply, StoreReply::ComponentsChanged(_))),
        "expected ComponentsChanged in {replies:?}"
    );

    let final_set = writer.workspace_components(ws.id).await.expect("final set");
    let htui_dir = canonical.join(HTUI_DIR);
    let actual_compose =
        std::fs::read_to_string(htui_dir.join(COMPOSE_FILE)).expect("compose written");
    let expected_compose = compose_file(&final_set)
        .expect("valid compose")
        .expect("compose present");
    assert_eq!(actual_compose, expected_compose);

    let env = project_env(&final_set, project.project_id);
    let actual_env = std::fs::read_to_string(htui_dir.join("api.env")).expect("api env written");
    assert_eq!(actual_env, env_file_text(&final_set.workspace_slug, &env));

    drop(tx);
    let _ = worker.await;
}
