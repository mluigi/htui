//! Requests that go to the agent runtime: tool paths, edit help, requirement rewrite and the login hand-off.

use super::*;

/// MOD-66 D7, blueprint B12: the tool-paths write is named by its own const, outside
/// `agent_settings::REQUEST_NAMES`, and a build with no agent runtime refuses it by name. This
/// pins `try_serve`'s arm.
#[tokio::test]
async fn set_tool_paths_is_named_and_refused_without_a_runtime() {
    let request = StoreRequest::SetToolPaths {
        agent_id: AgentId::new(),
        paths: BTreeMap::new(),
    };
    assert_eq!(request.name(), agent_settings::SET_TOOL_PATHS);
    assert_eq!(agent_settings::SET_TOOL_PATHS, "set_tool_paths");
    match serve(&demo(), &request).await {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, "set_tool_paths");
            assert_eq!(message, "no agent runtime in this build");
        }
        other => panic!("a tool-paths write with no runtime is refused, not served: {other:?}"),
    }
}

/// MOD-66 D7, blueprint H-4 and B13: the store loop's runtime list is a wildcard match, so a
/// forgotten line would compile and fall through to `try_serve`'s "no agent runtime in this
/// build". The loop hands the request to the runtime instead, which answers it exactly once
/// at its address, with its own sentence: "not a chat request" before the handler lands (T2),
/// the handler's refusal of an unknown agent after it (T3).
#[tokio::test]
async fn the_loop_hands_set_tool_paths_to_the_agent_runtime() {
    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
    let worker = spawn_with(
        Started::detached(Backend::memory(MemStore::demo())),
        req_rx,
        rep_tx,
        AgentRuntime::new(htui_agent::registry::DriverFactory::new()),
    );
    req_tx
        .send(RequestEnvelope {
            seq: 7,
            origin: Origin::App,
            request: StoreRequest::SetToolPaths {
                agent_id: AgentId::new(),
                paths: BTreeMap::new(),
            },
        })
        .expect("the worker is alive");
    drop(req_tx);
    tokio::time::timeout(std::time::Duration::from_secs(5), worker)
        .await
        .expect("the worker stops with its channel")
        .expect("the worker does not panic");

    // The loop has stopped, so everything it answered is queued.
    let mut replies = Vec::new();
    while let Ok(envelope) = rep_rx.try_recv() {
        replies.push(envelope);
    }
    let [envelope] = replies.as_slice() else {
        panic!("exactly one reply: {replies:?}")
    };
    assert_eq!(envelope.seq, 7);
    match &envelope.reply {
        StoreReply::Failed { request, message } => {
            assert_eq!(*request, "set_tool_paths");
            assert_ne!(
                message, "no agent runtime in this build",
                "the loop routed the request to try_serve, not to the agent runtime"
            );
            assert!(
                message.contains("not found"),
                "the handler's own refusal of an unknown agent (review N2): {message}"
            );
        }
        other => panic!("an unknown agent is refused: {other:?}"),
    }
}

/// A shell with no agent runtime answers each of the four by name, exactly once, rather than
/// serving a login from the loop or dropping the reply (MOD-21 D18).
#[tokio::test]
async fn try_serve_without_a_runtime_refuses_all_four_by_name() {
    for (request, name) in [
        (
            StoreRequest::AuthStart {
                agent_id: AgentId::new(),
            },
            "auth_start",
        ),
        (
            StoreRequest::AuthChoose {
                choice: AuthChoice::Method("m-one".to_owned()),
            },
            "auth_choose",
        ),
        (
            StoreRequest::AuthOpen {
                url: "https://h.invalid/login".to_owned(),
            },
            "auth_open",
        ),
        (StoreRequest::AuthCancel, "auth_cancel"),
    ] {
        match serve(&demo(), &request).await {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, name);
                assert_eq!(message, "no agent runtime in this build");
            }
            other => panic!("a login with no runtime is refused, not served: {other:?}"),
        }
    }
}

/// MOD-117 M1 D12: the catalogue update reads the network from the runtime's own task, so a
/// shell with no runtime refuses it by name, once, rather than serving it from the loop.
#[tokio::test]
async fn try_serve_without_a_runtime_refuses_the_update_by_name() {
    match serve(&demo(), &StoreRequest::UpdateComponentCatalogue).await {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, "update_component_catalogue");
            assert_eq!(message, "no agent runtime in this build");
        }
        other => panic!("an update with no runtime is refused, not served: {other:?}"),
    }
}

/// MOD-22 D266: the pasted address carries an authorization code, so neither the request's
/// `Debug` nor its envelope's prints it.
#[test]
fn an_auth_deliver_request_debugs_without_its_url() {
    let pasted = "http://127.0.0.1:39879/?code=CODE-SENTINEL-4f1c&state=STATE-SENTINEL-9a2e";
    let request = StoreRequest::AuthDeliver {
        url: RedirectUrl::new(pasted.to_owned()),
    };
    let envelope = RequestEnvelope {
        seq: 7,
        origin: Origin::App,
        request: request.clone(),
    };
    for shown in [
        format!("{request:?}"),
        format!("{request:#?}"),
        format!("{envelope:?}"),
        format!("{envelope:#?}"),
    ] {
        assert!(shown.contains("RedirectUrl(<redacted>)"), "{shown}");
        assert!(!shown.contains("CODE-SENTINEL-4f1c"), "the code leaked");
        assert!(!shown.contains("STATE-SENTINEL-9a2e"), "the state leaked");
    }
}

/// MOD-55: a help request whose body and request are sentinels.
fn edit_help_request() -> StoreRequest {
    StoreRequest::EditHelp {
        project_id: ids::PROJECT_HTUI,
        agent_id: AgentId::new(),
        prompt: htui_core::prompt::edit_help::HelpPrompt {
            target: htui_core::prompt::edit_help::HelpTarget::Skill {
                name: "rust-style".to_owned(),
            },
            body: "BODY-SENTINEL-7d3e".to_owned(),
            request: "REQUEST-SENTINEL-2b9a".to_owned(),
        },
    }
}

/// MOD-55 W-1: the help request's name is the shared constant the editors match on.
#[test]
fn an_edit_help_request_is_named_edit_help() {
    assert_eq!(EDIT_HELP, "edit_help");
    assert_eq!(edit_help_request().name(), EDIT_HELP);
}

/// MOD-55 W-2 (H-11): the body and the request may hold a secret, so neither the request's
/// `Debug` nor its envelope's prints them.
#[test]
fn an_edit_help_request_debugs_without_its_body() {
    let request = edit_help_request();
    let envelope = RequestEnvelope {
        seq: 7,
        origin: Origin::App,
        request: request.clone(),
    };
    for shown in [
        format!("{request:?}"),
        format!("{request:#?}"),
        format!("{envelope:?}"),
        format!("{envelope:#?}"),
    ] {
        assert!(shown.contains("rust-style"), "{shown}");
        assert!(!shown.contains("BODY-SENTINEL"), "the body leaked: {shown}");
        assert!(
            !shown.contains("REQUEST-SENTINEL"),
            "the request leaked: {shown}"
        );
    }
}

/// MOD-55 W-3: a build with no agent runtime refuses a help by name, exactly once.
#[tokio::test]
async fn edit_help_without_a_runtime_is_refused_by_name() {
    match serve(&demo(), &edit_help_request()).await {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, EDIT_HELP);
            assert_eq!(message, "no agent runtime in this build");
        }
        other => panic!("a help with no runtime is refused, not served: {other:?}"),
    }
}

/// MOD-118 M3 D4: a rewrite request whose description is a sentinel.
fn requirement_rewrite_request() -> StoreRequest {
    use htui_core::prompt::requirement_rewrite::{RewritePrompt, RewriteScope};
    StoreRequest::RequirementRewrite {
        project_id: ids::PROJECT_HTUI,
        prompt: RewritePrompt {
            description: "DESCRIPTION-SENTINEL-5c1f".to_owned(),
            scope: RewriteScope::Project {
                slug: "htui".to_owned(),
            },
            parents: Vec::new(),
            areas: Vec::new(),
            members: Vec::new(),
        },
    }
}

/// MOD-118 M3 D4: the rewrite's name and its no-light-model sentence are the shared
/// constants the modal matches on.
#[test]
fn a_requirement_rewrite_request_is_named_requirement_rewrite() {
    assert_eq!(REQUIREMENT_REWRITE, "requirement_rewrite");
    assert_eq!(requirement_rewrite_request().name(), REQUIREMENT_REWRITE);
    assert_eq!(
        NO_LIGHT_MODEL,
        "no light model is set (Settings \u{203a} Prompt \u{203a} Light model)"
    );
}

/// MOD-118 M3 D6: the description may hold a secret, so neither the request's `Debug` nor
/// its envelope's prints it.
#[test]
fn a_requirement_rewrite_request_debugs_without_its_description() {
    let request = requirement_rewrite_request();
    let envelope = RequestEnvelope {
        seq: 7,
        origin: Origin::App,
        request: request.clone(),
    };
    for shown in [
        format!("{request:?}"),
        format!("{request:#?}"),
        format!("{envelope:?}"),
        format!("{envelope:#?}"),
    ] {
        assert!(shown.contains("RequirementRewrite"), "{shown}");
        assert!(
            !shown.contains("DESCRIPTION-SENTINEL"),
            "the description leaked: {shown}"
        );
    }
}

/// MOD-118 M3 D4: a build with no agent runtime refuses a rewrite by name, exactly once.
#[tokio::test]
async fn requirement_rewrite_without_a_runtime_is_refused_by_name() {
    match serve(&demo(), &requirement_rewrite_request()).await {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, REQUIREMENT_REWRITE);
            assert_eq!(message, NO_AGENT_RUNTIME);
        }
        other => panic!("a rewrite with no runtime is refused, not served: {other:?}"),
    }
}

/// MOD-22's delivery joins MOD-21's four: a build with no agent runtime refuses it by name,
/// exactly once, rather than dropping it (D283).
#[tokio::test]
async fn auth_deliver_without_a_runtime_is_refused_by_name() {
    let request = StoreRequest::AuthDeliver {
        url: RedirectUrl::new("http://127.0.0.1:1/?code=c&state=s".to_owned()),
    };
    match serve(&demo(), &request).await {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, "auth_deliver");
            assert_eq!(message, "no agent runtime in this build");
        }
        other => panic!("a delivery with no runtime is refused, not served: {other:?}"),
    }
}

/// `R-NF-3` for a login, and the reason it is deferred at all: a flow waits on a **human** for
/// as long as the browser round trip takes, and the loop must serve everything else while it
/// does.
///
/// The fixture never answers `authenticate`, so the flow is provably still running while the
/// assertions hold. What the arm did before deferring is the whole subject: a `box_info()` and
/// an `agents()`, exactly what a probe and an install already await there — no spawn on the
/// loop, no writer left behind.
#[cfg(unix)]
#[tokio::test]
async fn the_loop_answers_other_requests_while_a_login_waits_for_a_human() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, agent_id) = crate::agent_worker::tests::auth::login_store(
        tmp.path(),
        &[("FIXTURE_KEY", "set"), ("FIXTURE_HOLD", "1")],
    )
    .await;

    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
    let worker = spawn_with(
        Started::detached(Backend::memory(store)),
        req_rx,
        rep_tx,
        crate::agent_worker::tests::auth::login_runtime(tmp.path()),
    );

    for (seq, request) in [
        (1, StoreRequest::AuthStart { agent_id }),
        (2, StoreRequest::Workspaces),
    ] {
        req_tx
            .send(RequestEnvelope {
                seq,
                origin: Origin::App,
                request,
            })
            .expect("the worker is alive");
    }

    let first = rep_rx.recv().await.expect("the worker answers");
    assert_eq!(
        first.seq, 2,
        "the loop is free the instant the login is deferred: {:?}",
        first.reply
    );
    assert!(
        matches!(first.reply, StoreReply::Workspaces(_)),
        "and it is a real answer, not a refusal: {:?}",
        first.reply
    );

    req_tx
        .send(RequestEnvelope {
            seq: 3,
            origin: Origin::App,
            request: StoreRequest::AuthCancel,
        })
        .expect("the worker is alive");

    drop(req_tx);
    let _ = worker.await;
}
