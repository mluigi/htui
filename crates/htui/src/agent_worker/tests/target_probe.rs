//! The target probe: its report line, its refusals and the one-probe-at-a-time slot.

use super::*;
use htui_agent::docker::probe::LoginHint;
use htui_core::model::{TargetId, TargetStatus};

fn report(outcome: Result<ProbedTarget, String>, login: Vec<LoginHint>) -> TargetProbeReport {
    TargetProbeReport {
        target: TargetId::new(),
        name: "dev".to_owned(),
        outcome,
        login,
    }
}

#[test]
fn the_status_line_names_the_target_and_the_outcome() {
    let ready = Ok(ProbedTarget {
        status: TargetStatus::Ready,
        agents_written: 2,
    });
    assert_eq!(
        report(ready.clone(), Vec::new()).status_line(),
        "target dev probed: ready \u{b7} 2 agent rows"
    );
    let hint = LoginHint {
        agent: AgentId::new(),
        agent_name: "one".to_owned(),
        command: "docker run --rm -it img".to_owned(),
    };
    assert_eq!(
        report(ready, vec![hint]).status_line(),
        "target dev probed: ready \u{b7} 2 agent rows \u{b7} log in: one"
    );
    assert_eq!(
        report(Err("\n  docker is down\nexit 1".to_owned()), Vec::new()).status_line(),
        "target dev probe failed: docker is down"
    );
}

#[test]
fn the_kind_refusal_names_the_target() {
    assert!(
        probe_kind_refused("local")
            .starts_with("target local: only a docker, ssh or ssh_docker target")
    );
}

/// One target probe per process: a held slot refuses the next before the target is read.
#[tokio::test]
async fn a_held_slot_refuses_the_next_probe() {
    let backend = Backend::memory(MemStore::demo());
    let mut runtime = AgentRuntime::new(DriverFactory::new());
    runtime.target_probe = Some(tokio::spawn(std::future::pending()));
    assert!(runtime.target_probe_running());
    assert!(
        !runtime.box_probe_running(),
        "the box probe's slot is apart"
    );

    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(3, StoreRequest::ProbeTarget(TargetId::new())),
        )
        .await;
    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, PROBE_TARGET);
            assert!(message.contains(TARGET_PROBE_RUNNING), "{message}");
        }
        other => panic!("refused inline: {other:?}"),
    }
    runtime.target_probe.take().expect("still held").abort();
}
