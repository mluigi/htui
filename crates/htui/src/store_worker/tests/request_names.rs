//! The names of requests: every arm of the name table and the settings lists that mirror it.

use super::*;

/// The four login requests are named like every other, and a build with no runtime says so
/// rather than dropping the reply (MOD-21 D18).
#[test]
fn name_arms_are_stable() {
    assert_eq!(StoreRequest::ProjectTypes.name(), "project_types");
    // MOD-117 M1: the six component catalogue requests.
    let kind = ComponentKindId::new();
    let spec = htui_core::model::component_kind::bundled().kinds[0]
        .1
        .clone();
    for (request, name) in [
        (StoreRequest::ComponentKinds, "component_kinds"),
        (
            StoreRequest::AddComponentKind {
                new: Box::new(NewComponentKind {
                    id: kind,
                    slug: "mine".to_owned(),
                    spec: spec.clone(),
                }),
            },
            "add_component_kind",
        ),
        (
            StoreRequest::EditComponentKind {
                id: kind,
                expected: Utc::now(),
                spec: Box::new(spec),
            },
            "edit_component_kind",
        ),
        (
            StoreRequest::DeleteComponentKind { id: kind },
            "delete_component_kind",
        ),
        (
            StoreRequest::SetComponentCatalogueUrl { url: None },
            "set_component_catalogue_url",
        ),
        (
            StoreRequest::UpdateComponentCatalogue,
            "update_component_catalogue",
        ),
    ] {
        assert_eq!(request.name(), name);
    }
    // MOD-117 M2 D12: the five of `components::REQUEST_NAMES`, in that order.
    let component = ComponentId::new();
    let components = [
        StoreRequest::WorkspaceComponents(ids::WORKSPACE_PLATFORM),
        StoreRequest::ProposeComponentPorts {
            workspace: ids::WORKSPACE_PLATFORM,
            wanted: Vec::new(),
        },
        StoreRequest::AddComponent {
            new: Box::new(NewComponent {
                id: component,
                workspace_id: ids::WORKSPACE_PLATFORM,
                project_id: None,
                name: "db".to_owned(),
                kind_id: kind,
                version: "18".to_owned(),
                containers: vec!["main".to_owned()],
                services: Vec::new(),
                ports: Vec::new(),
            }),
        },
        StoreRequest::RemoveComponent { id: component },
        StoreRequest::SetComponentUse {
            component,
            project: ids::PROJECT_AGY,
            to: UseChoice::Own,
        },
    ];
    assert_eq!(
        components
            .iter()
            .map(StoreRequest::name)
            .collect::<Vec<_>>(),
        components::REQUEST_NAMES
    );
    // MOD-117 M3 D10: the five of `component_host::REQUEST_NAMES`, in that order, none of
    // them one of `components::REQUEST_NAMES`.
    let hosted = [
        StoreRequest::ComponentStatus(ids::WORKSPACE_PLATFORM),
        StoreRequest::StartComponent {
            component,
            project: None,
        },
        StoreRequest::StopComponent {
            component,
            project: Some(ids::PROJECT_AGY),
        },
        StoreRequest::RetireComponents(crate::component_host::Retire::Component {
            workspace: ids::WORKSPACE_PLATFORM,
            component,
        }),
        StoreRequest::SyncComponentSecrets(crate::component_host::ComponentSync::Workspace(
            ids::WORKSPACE_PLATFORM,
        )),
    ];
    assert_eq!(
        hosted.iter().map(StoreRequest::name).collect::<Vec<_>>(),
        crate::component_host::REQUEST_NAMES
    );
    assert!(
        hosted
            .iter()
            .all(|request| !components::REQUEST_NAMES.contains(&request.name())),
        "M2's `serve` never routes them"
    );
    // MOD-116 M3 D15: the five of `workspace_setup::REQUEST_NAMES`, in that order.
    let setup = [
        StoreRequest::NewWorkspace {
            slug: String::new(),
            name: String::new(),
            description: String::new(),
            folder: String::new(),
        },
        StoreRequest::EditWorkspace {
            id: ids::WORKSPACE_PLATFORM,
            expected: Utc::now(),
            patch: WorkspacePatch::default(),
            folder: String::new(),
        },
        StoreRequest::NewProject {
            workspace: ids::WORKSPACE_PLATFORM,
            slug: String::new(),
            name: String::new(),
            description: String::new(),
            source: ProjectSource::NewRepo,
        },
        StoreRequest::TargetChoices(ids::WORKSPACE_PLATFORM),
        StoreRequest::SetWorkspaceTarget {
            workspace: ids::WORKSPACE_PLATFORM,
            expected: Utc::now(),
            target: None,
        },
    ];
    assert_eq!(
        setup.iter().map(StoreRequest::name).collect::<Vec<_>>(),
        workspace_setup::REQUEST_NAMES
    );
    assert_eq!(
        StoreRequest::WorkspaceRunCounts.name(),
        "workspace_run_counts"
    );
    assert_eq!(
        StoreRequest::WorkspaceOverview(ids::WORKSPACE_PLATFORM).name(),
        "workspace_overview"
    );
    assert_eq!(
        StoreRequest::StopWorkspaces {
            mode: StopMode::Graceful,
            targets: Vec::new(),
        }
        .name(),
        "stop_workspaces"
    );
    assert_eq!(
        StoreRequest::ResumeWorkspace {
            workspace: ids::WORKSPACE_PLATFORM,
            decided_on: None,
        }
        .name(),
        "resume_workspace"
    );
    assert_eq!(
        StoreRequest::WorkerLogs { after: None }.name(),
        "worker_logs"
    );
    assert_eq!(StoreRequest::Activity { after: None }.name(), "activity");
    assert_eq!(StoreRequest::SweepRetention.name(), "sweep_retention");
    assert_eq!(
        StoreRequest::AuthStart {
            agent_id: AgentId::new()
        }
        .name(),
        "auth_start"
    );
    assert_eq!(
        StoreRequest::AuthChoose {
            choice: AuthChoice::Logout
        }
        .name(),
        "auth_choose"
    );
    assert_eq!(
        StoreRequest::AuthOpen {
            url: "https://h.invalid/login".to_owned()
        }
        .name(),
        "auth_open"
    );
    assert_eq!(StoreRequest::AuthCancel.name(), "auth_cancel");
    assert_eq!(
        StoreRequest::AuthDeliver {
            url: RedirectUrl::new("http://127.0.0.1:1/".to_owned())
        }
        .name(),
        "auth_deliver"
    );
    assert_eq!(
        StoreRequest::ChatFollow {
            step_id: StepId::new()
        }
        .name(),
        "chat_follow"
    );
}

/// The four box requests are named exactly as `box_settings::REQUEST_NAMES` lists them, so
/// the section's `Failed` match and the worker cannot drift apart (MOD-7 milestone 2, D46;
/// MOD-51 D4; MOD-122 M2 F9).
#[test]
fn box_requests_are_named_as_box_settings_lists_them() {
    assert_eq!(
        [
            StoreRequest::Boxes.name(),
            StoreRequest::EditBox {
                box_id: BoxId::new(),
                expected: 0,
                edit: BoxEdit::default(),
            }
            .name(),
            StoreRequest::SetProbeSpec {
                overlay: None,
                expected: None,
            }
            .name(),
            StoreRequest::SetBoxLogLevel {
                box_id: BoxId::new(),
                level: LogShipLevel::Debug,
            }
            .name(),
        ],
        box_settings::REQUEST_NAMES
    );
    // MOD-43 M1 P11: served beside them, but not one of them.
    let choices = StoreRequest::RunOnChoices {
        item: ids::HTUI_FEAT_1,
    }
    .name();
    assert_eq!(choices, "run_on_choices");
    assert!(!box_settings::REQUEST_NAMES.contains(&choices));
}

/// The five target requests are named exactly as `target_settings::REQUEST_NAMES` lists
/// them, so the section's `Failed` match and the worker cannot drift apart (MOD-44 M3,
/// MOD-131 M1, M3).
#[test]
fn target_requests_are_named_as_target_settings_lists_them() {
    assert_eq!(
        [
            StoreRequest::Targets.name(),
            StoreRequest::AddDockerTarget {
                name: String::new(),
                image: String::new(),
            }
            .name(),
            StoreRequest::RetireTarget {
                id: htui_core::model::TargetId::new(),
                expected: Utc::now(),
            }
            .name(),
            StoreRequest::AddSshTarget {
                name: String::new(),
                host: String::new(),
                user: None,
                port: None,
            }
            .name(),
            StoreRequest::AddSshDockerTarget {
                name: String::new(),
                host: String::new(),
                user: None,
                port: None,
                image: String::new(),
            }
            .name(),
        ],
        target_settings::REQUEST_NAMES
    );
}

/// MOD-44 M3 P38: an add offline is refused before any read, by name.
#[tokio::test]
async fn try_serve_refuses_an_add_offline() {
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = CacheStore::open(root.path(), "targets-offline", PgStore::schema_version())
        .await
        .expect("a fresh mirror");
    let backend = Backend::Offline {
        cache,
        since: Some(Utc::now()),
    };
    let request = StoreRequest::AddDockerTarget {
        name: "dev".to_owned(),
        image: "img:1".to_owned(),
    };
    match try_serve(&backend, &request).await {
        Err(StoreError::Unreachable(message)) => assert_eq!(message, DATABASE_UNREACHABLE),
        other => panic!("offline, the add is unreachable: {other:?}"),
    }
}

/// The three agent registry requests are named exactly as `agent_settings::REQUEST_NAMES`
/// lists them, so the section's `Failed` match and the worker cannot drift apart (MOD-23
/// D241).
#[test]
fn agent_requests_are_named_as_agent_settings_lists_them() {
    let draft = agent_settings::draft_of(&htui_core::model::agent::seed_rows(Utc::now())[0]);
    assert_eq!(
        [
            StoreRequest::CreateAgent {
                name: "agent-x".to_owned(),
                draft: draft.clone(),
                settings_from: None,
            }
            .name(),
            StoreRequest::EditAgent {
                agent_id: AgentId::new(),
                expected: Utc::now(),
                draft,
            }
            .name(),
            StoreRequest::SetAgentOnBox {
                agent_id: AgentId::new(),
                enabled: false,
            }
            .name(),
        ],
        agent_settings::REQUEST_NAMES
    );
}

/// The seven queue requests are named exactly as `QUEUE_REQUEST_NAMES` lists them, so the
/// Backlog's `Failed` match and the worker cannot drift apart (MOD-12 D9).
#[test]
fn queue_requests_are_named_as_queue_request_names_lists_them() {
    assert_eq!(
        [
            StoreRequest::QueueState.name(),
            StoreRequest::QueueItem {
                item: ids::HTUI_ANA_2,
                workspace: ids::WORKSPACE_PLATFORM,
            }
            .name(),
            StoreRequest::DequeueItem {
                item: ids::HTUI_ANA_2,
            }
            .name(),
            StoreRequest::ResumeQueue {
                expect_paused: true,
            }
            .name(),
            StoreRequest::PauseQueue { expect: None }.name(),
            StoreRequest::QueueOverview.name(),
            StoreRequest::MoveQueueEntry {
                item: ids::HTUI_ANA_2,
                to: QueueMove::Up,
            }
            .name(),
        ],
        QUEUE_REQUEST_NAMES
    );
}

/// The three queue-setting requests are named exactly as `queue_settings::REQUEST_NAMES` lists
/// them, so the section's `Failed` match and the worker cannot drift apart (MOD-12 M2 D9).
#[test]
fn queue_settings_requests_are_named_as_request_names_lists_them() {
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI],
    };
    assert_eq!(
        [
            StoreRequest::QueueSettings(scope.clone()).name(),
            StoreRequest::SetQueueSetting {
                scope: scope.clone(),
                target: QueueTarget::Box(ids::BOX),
                key: QueueSetting::MaxConcurrentItems,
                value: Value::from(1),
                expected: QueueToken::EditVersion(0),
            }
            .name(),
            StoreRequest::ClearQueueSetting {
                scope,
                target: QueueTarget::Box(ids::BOX),
                key: QueueSetting::MaxConcurrentItems,
                expected: QueueToken::EditVersion(0),
            }
            .name(),
        ],
        queue_settings::REQUEST_NAMES
    );
}

/// MOD-47 M4 T6c: the three live relay requests are named exactly as
/// `live_relay_settings::REQUEST_NAMES` lists them, and `is_live_relay` picks only them.
#[test]
fn live_relay_requests_are_named_as_live_relay_settings_lists_them() {
    let url = htui_core::model::LiveRelayUrl::parse("https://relay.example").expect("a URL");
    let requests = [
        StoreRequest::LiveRelayInfo,
        StoreRequest::SetLiveRelayUrl {
            url,
            expected: None,
        },
        StoreRequest::ClearLiveRelayUrl {
            expected: Utc::now(),
        },
    ];
    assert_eq!(
        requests.each_ref().map(StoreRequest::name),
        [
            "live_relay_info",
            "set_live_relay_url",
            "clear_live_relay_url"
        ]
    );
    assert_eq!(
        requests.each_ref().map(StoreRequest::name),
        crate::live_relay_settings::REQUEST_NAMES
    );
    assert!(requests.iter().all(StoreRequest::is_live_relay));
    assert!(!StoreRequest::QdrantInfo.is_live_relay());
    assert!(!StoreRequest::BoxInfo.is_live_relay());
}
