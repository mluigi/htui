//! A walk's secrets: injected into every session's env and masking everything it persists.

use std::sync::Arc;

use htui_agent::conformance::{Script, ScriptEvent};
use htui_agent::error::DriverError;
use htui_agent::event::{DoneEvent, DriverEvent, StopReason, TextChunk};
use htui_core::fixtures::ids;
use htui_core::model::{Gate, RunId, RunMode, RunStatus, RunStep, Status, StepStatus};
use htui_core::secret::fake::{FakeSecretProvider, FakeSecretSource};
use htui_core::secret::{INFISICAL, NO_SECRET_SOURCE, SecretError, project_scope};
use htui_core::store::{ReadStore as _, WriteStore as _};

use super::Harness;
use crate::command::{Command, CommandOutcome, EngineError, GateAnswer};
use crate::engine::{SessionKey, failure_text, remasked, remasked_driver};
use crate::fake::{FakeOrchestrator, FakeVerifier, ScriptedStep};
use crate::status::RunFailure;
use crate::verify::VerifyReport;

const SCOPE: &str = r#"{"project_id":"p1","environment":"dev","path":"/"}"#;
/// Long and not pattern-shaped, so a refusal can never stand in for a mask.
const VALUE: &str = "zq7-resolved-value-0123456789";

fn key(phase: &str) -> SessionKey<'_> {
    SessionKey {
        phase,
        attempt: 1,
        fanout_index: 0,
        call: 0,
    }
}

fn start_feat_3() -> Command {
    Command::StartRun {
        item: ids::HTUI_FEAT_3,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    }
}

/// `FEAT-3`'s project given an Infisical scope, and a source resolving `pairs`.
fn provider_project(harness: &Harness, pairs: &[(&str, &str)]) -> Arc<FakeSecretProvider> {
    columns(harness, Some(INFISICAL), Some(SCOPE));
    let provider = Arc::new(FakeSecretProvider::resolving(pairs));
    harness
        .orch
        .set_secret_source(Arc::new(FakeSecretSource::new(provider.clone())));
    provider
}

fn columns(harness: &Harness, provider: Option<&str>, scope: Option<&str>) {
    harness
        .orch
        .store
        .set_project_secret_columns(ids::PROJECT_HTUI, provider, scope);
}

fn source(harness: &Harness, provider: FakeSecretProvider) {
    harness
        .orch
        .set_secret_source(Arc::new(FakeSecretSource::new(Arc::new(provider))));
}

/// A column fault planted on `FEAT-3`'s project, with a resolving source, and the
/// refusal `project_scope` gives those columns.
fn column_fault(harness: &Harness, provider: Option<&str>, scope: Option<&str>) -> SecretError {
    columns(harness, provider, scope);
    source(
        harness,
        FakeSecretProvider::resolving(&[("API_KEY", VALUE)]),
    );
    let project = htui_core::fixtures::demo_data()
        .projects
        .into_iter()
        .find(|project| project.id == ids::PROJECT_HTUI)
        .map(|project| htui_core::model::Project {
            secret_provider: provider.map(str::to_owned),
            secret_scope: scope.map(str::to_owned),
            ..project
        })
        .expect("the demo fixture holds the project");
    project_scope(&project).expect_err("the columns are a fault")
}

/// An Infisical project whose provider fails with `cause`.
fn failing(harness: &Harness, cause: SecretError) -> SecretError {
    columns(harness, Some(INFISICAL), Some(SCOPE));
    source(harness, FakeSecretProvider::failing(cause.clone()));
    cause
}

/// `FEAT-3` freed, `prd` ungated: `prd` and `plan` walk, and the run parks at `plan`'s
/// gate.
async fn feat_3_with_prd_ungated(harness: &Harness) {
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.gate = Gate::Never;
            }
        })
        .await;
}

/// The `FEAT-3` run the walk started: the one that is not the seeded, cancelled `RUN_2`.
async fn started_run(orch: &FakeOrchestrator) -> RunId {
    orch.store
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|run| run.id != ids::RUN_2)
        .expect("the walk created a run")
        .id
}

async fn step_at(orch: &FakeOrchestrator, run: RunId, position: i32) -> RunStep {
    orch.steps(run)
        .await
        .into_iter()
        .find(|step| step.position == position && step.fanout_index == 0)
        .expect("the walk created the step")
}

/// Every payload the step's log holds, as text.
async fn log_text(orch: &FakeOrchestrator, step: &RunStep) -> Vec<String> {
    orch.store
        .step_events(step.id)
        .await
        .expect("MemStore never fails a read")
        .unwrap_or_default()
        .iter()
        .map(|event| event.payload.to_string())
        .collect()
}

/// MOD-10 D13: a secrets refusal is typed, and its sentence is the cause's `refusal()`.
#[test]
fn failure_text_types_a_secrets_refusal() {
    let err = EngineError::Secrets(SecretError::NoIdentity);
    assert_eq!(
        failure_text("prd", &err),
        RunFailure::SecretsRefused {
            cause: SecretError::NoIdentity,
        }
        .to_string()
    );
    assert_eq!(err.to_string(), SecretError::NoIdentity.refusal());
}

/// MOD-10 D12, R-SEC-2: the session's env is the resolved map, key for key.
#[tokio::test]
async fn a_provider_project_s_session_gets_the_resolved_env() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    let provider = provider_project(
        &harness,
        &[("API_KEY", VALUE), ("DB_URL", "postgres-not-a-secret-123")],
    );

    Box::pin(harness.dispatch(start_feat_3()))
        .await
        .expect("the walk parks at prd's gate");

    let spec = harness.orch.spec_for(&key("prd")).expect("prd started");
    assert_eq!(
        spec.env,
        std::collections::BTreeMap::from([
            ("API_KEY".to_owned(), VALUE.to_owned()),
            ("DB_URL".to_owned(), "postgres-not-a-secret-123".to_owned()),
        ])
    );
    assert_eq!(provider.resolves(), 1);
}

#[tokio::test]
async fn a_provider_less_project_s_session_gets_no_env_and_never_touches_the_source() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    let source = Arc::new(FakeSecretSource::new(Arc::new(
        FakeSecretProvider::resolving(&[("API_KEY", VALUE)]),
    )));
    harness.orch.set_secret_source(source.clone());

    Box::pin(harness.dispatch(start_feat_3()))
        .await
        .expect("the walk parks at prd's gate");

    let spec = harness.orch.spec_for(&key("prd")).expect("prd started");
    assert!(spec.env.is_empty(), "{:?}", spec.env.keys());
    assert_eq!(source.calls(), 0);
}

/// MOD-10 D13 (blueprint A-1, A-2) on the plain path: every cause fails the run with its
/// own sentence before the isolator, the recorder or a driver is touched.
#[tokio::test]
async fn a_refused_resolution_fails_the_plain_run_before_any_agent_starts() {
    type Setup = fn(&Harness) -> SecretError;
    let cases: [(&str, Setup); 8] = [
        ("no source", |harness| {
            columns(harness, Some(INFISICAL), Some(SCOPE));
            SecretError::Config(NO_SECRET_SOURCE.to_owned())
        }),
        ("unknown kind", |harness| {
            column_fault(harness, Some("vault"), Some(SCOPE))
        }),
        ("missing scope", |harness| {
            column_fault(harness, Some(INFISICAL), None)
        }),
        ("bad scope", |harness| {
            column_fault(harness, Some(INFISICAL), Some("{}"))
        }),
        ("bad credentials", |harness| {
            failing(harness, SecretError::BadCredentials)
        }),
        ("unreachable", |harness| {
            failing(
                harness,
                SecretError::Unreachable {
                    endpoint: "/api/v1/auth/universal-auth/login",
                    cause: "connection refused".to_owned(),
                },
            )
        }),
        ("cooling down", |harness| {
            failing(
                harness,
                SecretError::LoginCoolingDown {
                    retry_after_secs: 30,
                },
            )
        }),
        ("reserved key", |harness| {
            columns(harness, Some(INFISICAL), Some(SCOPE));
            source(
                harness,
                FakeSecretProvider::resolving(&[
                    ("API_KEY", VALUE),
                    ("HTUI_LOG", "debug-everything"),
                ]),
            );
            SecretError::ReservedKey {
                key: "HTUI_LOG".to_owned(),
            }
        }),
    ];
    for (case, setup) in cases {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        let cause = setup(&harness);

        let walked = Box::pin(harness.dispatch(start_feat_3())).await;

        assert!(
            matches!(&walked, Err(EngineError::Secrets(refused)) if *refused == cause),
            "{case}: the walk answers the refusal: {walked:?}"
        );
        let run = started_run(&harness.orch).await;
        let row = harness.orch.run(run).await;
        assert_eq!(
            (row.status, row.failure),
            (RunStatus::Failed, Some(cause.refusal())),
            "{case}"
        );
        let prd = step_at(&harness.orch, run, 0).await;
        assert_eq!(prd.status, StepStatus::Failed, "{case}");
        assert_eq!(prd.trim_record, None, "{case}: no trim record");
        assert!(
            log_text(&harness.orch, &prd).await.is_empty(),
            "{case}: no event"
        );
        assert!(
            harness.orch.spec_for(&key("prd")).is_none(),
            "{case}: no driver.start"
        );
        assert_eq!(harness.orch.isolator.prepares(), 0, "{case}: no tree");
        assert_ne!(
            harness.orch.item(ids::HTUI_FEAT_3).await.status,
            Status::Blocked,
            "{case}: `fail_hard` never blocks the item"
        );
    }
}

/// MOD-61 at engine level (blueprint A-1): the trim record and the seq-0 prompt row are
/// written before the session, and both are masked with the resolved value.
#[tokio::test]
async fn mod61_a_trim_record_and_a_prompt_equal_to_a_resolved_value_are_stored_redacted() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    // The repo name reaches the trim record (`excerpts.roots[].repo`) but not the prompt
    // text; the item body reaches the prompt text.
    harness.add_primary_repo_named(VALUE).await;
    let row = harness.orch.item(ids::HTUI_FEAT_3).await;
    harness
        .orch
        .store
        .update_item(
            ids::HTUI_FEAT_3,
            row.version,
            htui_core::model::ItemPatch {
                body: Some(format!("the token is {VALUE}, keep it")),
                author_id: row.created_by,
                reason: "a test's edit".to_owned(),
                ..htui_core::model::ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");
    provider_project(&harness, &[("REPO_TOKEN", VALUE)]);

    Box::pin(harness.dispatch(start_feat_3()))
        .await
        .expect("the walk parks at prd's gate");

    let run = started_run(&harness.orch).await;
    let failure = harness.orch.run(run).await.failure.unwrap_or_default();
    assert!(
        !failure.starts_with("prompt refused"),
        "M1 H-15: the assembler refused first; the trim path was not exercised: {failure}"
    );
    let prd = step_at(&harness.orch, run, 0).await;
    let trim = prd
        .trim_record
        .as_ref()
        .expect("prd recorded its trim record")
        .to_string();
    assert!(!trim.contains(VALUE), "{trim}");
    assert!(
        trim.contains("[REDACTED]"),
        "the repo slug was masked: {trim}"
    );
    let prompt = harness
        .orch
        .store
        .step_events(prd.id)
        .await
        .expect("MemStore never fails a read")
        .expect("prd recorded its session")
        .into_iter()
        .find(|event| event.seq == 0)
        .expect("seq 0 is the prompt")
        .payload
        .to_string();
    assert!(!prompt.contains(VALUE), "{prompt}");
    assert!(
        prompt.contains("the token is [REDACTED], keep it"),
        "{prompt}"
    );
    let spec = harness.orch.spec_for(&key("prd")).expect("prd started");
    assert_eq!(spec.env.get("REPO_TOKEN").map(String::as_str), Some(VALUE));
}

/// MOD-61: an agent that echoes a resolved value never has it stored.
#[tokio::test]
async fn mod61_an_agent_echoing_a_resolved_value_is_stored_redacted() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    provider_project(&harness, &[("API_KEY", VALUE)]);
    harness.orch.script(
        "prd",
        1,
        ScriptedStep {
            script: Script::one_turn(vec![
                ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
                    text: format!("the key is {VALUE}, see"),
                    message_id: None,
                })),
                ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
                    stop_reason: StopReason::EndTurn,
                })),
            ]),
            output: Some("the prd".into()),
            spawn_failure: None,
        },
    );

    Box::pin(harness.dispatch(start_feat_3()))
        .await
        .expect("the walk parks at prd's gate");

    let run = started_run(&harness.orch).await;
    let prd = step_at(&harness.orch, run, 0).await;
    let log = log_text(&harness.orch, &prd).await;
    assert!(log.iter().all(|row| !row.contains(VALUE)), "{log:?}");
    assert!(
        log.iter()
            .any(|row| row.contains("the key is [REDACTED], see")),
        "the echo was recorded masked: {log:?}"
    );
}

/// MOD-10 D11, D14: one resolution per walk, whatever the number of live steps.
#[tokio::test]
async fn a_walk_resolves_once_across_its_steps() {
    let harness = Harness::new().await;
    feat_3_with_prd_ungated(&harness).await;
    let provider = provider_project(&harness, &[("API_KEY", VALUE)]);

    Box::pin(harness.dispatch(start_feat_3()))
        .await
        .expect("the walk parks at plan's gate");

    let run = started_run(&harness.orch).await;
    assert_eq!(
        step_at(&harness.orch, run, 1).await.status,
        StepStatus::AwaitingApproval
    );
    assert!(
        harness.orch.spec_for(&key("plan")).is_some(),
        "plan's session ran"
    );
    assert_eq!(provider.resolves(), 1, "prd and plan share one resolution");
}

/// MOD-10 D14: a resumed walk is a new walk, and resolves again.
#[tokio::test]
async fn a_resumed_walk_resolves_again() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    let provider = provider_project(&harness, &[("API_KEY", VALUE)]);
    Box::pin(harness.dispatch(start_feat_3()))
        .await
        .expect("the walk parks at prd's gate");
    let run = started_run(&harness.orch).await;
    let prd = step_at(&harness.orch, run, 0).await;
    assert_eq!(prd.status, StepStatus::AwaitingApproval);
    assert_eq!(provider.resolves(), 1);

    let answered = Box::pin(harness.dispatch(Command::AnswerGate {
        run,
        step: prd.id,
        answer: GateAnswer::Approved,
    }))
    .await
    .expect("the gate is answerable");
    assert!(
        matches!(answered, CommandOutcome::Answered { .. }),
        "{answered:?}"
    );

    let plan = harness.orch.spec_for(&key("plan")).expect("plan started");
    assert_eq!(plan.env.get("API_KEY").map(String::as_str), Some(VALUE));
    assert_eq!(
        provider.resolves(),
        2,
        "the second dispatch is a second walk"
    );
}

/// Blueprint A-11 (kept 2026-10-06): a verify command that printed a file holding a
/// resolved value is masked with the walk's scrubber before `command_run.output`.
#[tokio::test]
async fn a_verify_output_holding_a_resolved_value_is_masked() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    provider_project(&harness, &[("API_KEY", VALUE)]);
    harness.orch.verifier.script_report(VerifyReport {
        output: format!("leaked {VALUE}"),
        ..FakeVerifier::pass()
    });

    Box::pin(harness.dispatch(start_feat_3()))
        .await
        .expect("the walk parks at prd's gate");

    let run = started_run(&harness.orch).await;
    let prd = step_at(&harness.orch, run, 0).await;
    let rows = harness
        .orch
        .store
        .command_runs(prd.id)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(rows.len(), 1, "the verify ran once");
    assert_eq!(rows[0].output.as_deref(), Some("leaked [REDACTED]"));
}

/// MOD-10 R1 L2: a verify output past the 64 KiB cap is a tail, and a resolved value the
/// cap cut leaves its suffix at the tail's start, which no mask can match. The re-mask
/// drops the tail's first hold-back bytes and marks the drop.
#[tokio::test]
async fn a_cut_verify_tail_keeps_no_suffix_of_a_resolved_value() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    provider_project(&harness, &[("API_KEY", VALUE)]);
    let rest = "the build went on. ".repeat(10);
    harness.orch.verifier.script_report(VerifyReport {
        // The cap kept the value from its fifth byte on.
        output: format!("{}{rest}", &VALUE[4..]),
        truncated: true,
        ..FakeVerifier::pass()
    });

    Box::pin(harness.dispatch(start_feat_3()))
        .await
        .expect("the walk parks at prd's gate");

    let run = started_run(&harness.orch).await;
    let prd = step_at(&harness.orch, run, 0).await;
    let rows = harness
        .orch
        .store
        .command_runs(prd.id)
        .await
        .expect("MemStore never fails a read");
    let stored = rows[0].output.clone().unwrap_or_default();
    for start in 0..=VALUE.len() - htui_core::scrub::MIN_MASKED_LEN {
        assert!(!stored.contains(&VALUE[start..]), "{stored}");
    }
    assert!(stored.starts_with(crate::verify::TRUNCATED), "{stored}");
    assert!(
        stored.ends_with(&rest[100..]),
        "the rest of the tail is kept: {stored}"
    );
}

/// `FEAT-3` started over a primary repo, parked at `prd`, and `prd` promoted: the run and
/// the promoted step, ready for an `AcceptArtifact`.
async fn promoted_prd(harness: &Harness) -> (RunId, htui_core::model::StepId) {
    harness.add_primary_repo().await;
    let (run, prd) = super::started(harness).await;
    Box::pin(harness.dispatch(Command::PromoteStep {
        run,
        step: prd,
        chat_open: false,
    }))
    .await
    .expect("a parked step is promotable");
    (run, prd)
}

fn accept(run: RunId, step: htui_core::model::StepId) -> Command {
    Command::AcceptArtifact {
        run,
        step,
        chat_live: false,
    }
}

/// Blueprint A-11 on `AcceptArtifact`: the accept's dispatch is a walk of its own, and
/// its verify re-masks with that walk's secrets, resolved before the verify runs.
#[tokio::test]
async fn an_accept_verify_output_holding_a_resolved_value_is_masked() {
    let harness = Harness::new().await;
    let (run, prd) = promoted_prd(&harness).await;
    let provider = provider_project(&harness, &[("API_KEY", VALUE)]);
    harness.orch.verifier.script_report(VerifyReport {
        output: format!("leaked {VALUE}"),
        ..FakeVerifier::pass()
    });

    let accepted = Box::pin(harness.dispatch(accept(run, prd)))
        .await
        .expect("a promoted step with its document");
    assert!(
        matches!(accepted, CommandOutcome::Accepted { .. }),
        "{accepted:?}"
    );

    let rows = harness
        .orch
        .store
        .command_runs(prd)
        .await
        .expect("MemStore never fails a read");
    assert!(
        rows.iter()
            .all(|row| !row.output.as_deref().unwrap_or_default().contains(VALUE)),
        "{rows:?}"
    );
    assert_eq!(
        rows.last().and_then(|row| row.output.as_deref()),
        Some("leaked [REDACTED]"),
        "the accept's verify was recorded masked"
    );
    assert_eq!(
        provider.resolves(),
        1,
        "the accept and the walk it resumes share one resolution"
    );
}

/// Blueprint A-11 on `AcceptArtifact`: a refused resolution refuses the accept before
/// its lease, its verify and its first write; the step stays promoted and parked.
#[tokio::test]
async fn a_refused_resolution_refuses_the_accept_and_writes_nothing() {
    let harness = Harness::new().await;
    let (run, prd) = promoted_prd(&harness).await;
    let cause = failing(
        &harness,
        SecretError::Unreachable {
            endpoint: "/api/v1/auth/universal-auth/login",
            cause: "connection refused".to_owned(),
        },
    );
    let steps = harness.orch.steps(run).await;
    let rows = harness
        .orch
        .store
        .command_runs(prd)
        .await
        .expect("MemStore never fails a read");
    let verifies = harness.orch.verifier.runs();

    let refused = Box::pin(harness.dispatch(accept(run, prd)))
        .await
        .expect_err("the walk's secrets were refused");
    assert!(
        matches!(&refused, EngineError::Secrets(refusal) if *refusal == cause),
        "{refused}"
    );
    assert_eq!(harness.orch.verifier.runs(), verifies, "no verify ran");
    assert_eq!(harness.orch.steps(run).await, steps, "nothing was written");
    assert_eq!(
        harness
            .orch
            .store
            .command_runs(prd)
            .await
            .expect("MemStore never fails a read"),
        rows
    );
    assert_eq!(
        harness.orch.run(run).await.status,
        RunStatus::AwaitingApproval,
        "the run stays parked at the promoted step"
    );
}

/// The dual-valid M1 Anthropic fixture: refused by every scrubber's credential rules.
const ANT_KEY: &str = "sk-ant-api03-abcdefghijklmnopqrstuvwx";

/// MOD-10 R1: a verify output the walk's scrubber masks keeps its text masked, and one it
/// refuses is stored as the verifier's own withheld sentence, never as an empty string.
#[test]
fn a_refused_verify_output_is_stored_as_the_withheld_sentence() {
    let scrubber = htui_core::scrub::MinimalScrubber::new([VALUE.to_owned()]);
    assert_eq!(remasked(&scrubber, format!("ok {VALUE}")), "ok [REDACTED]");
    let refused = format!("leaked {ANT_KEY}");
    let bytes = refused.len();
    assert_eq!(
        remasked(&scrubber, refused),
        crate::verify::scrub_refused(bytes)
    );
}

/// MOD-10 R1 H1: a driver's error text (a CLI agent's stderr tail) is masked with the
/// walk's scrubber, and a refused one is replaced, never emptied.
#[test]
fn a_driver_error_s_text_is_remasked_or_withheld() {
    let scrubber = htui_core::scrub::MinimalScrubber::new([VALUE.to_owned()]);
    let masked = remasked_driver(
        &scrubber,
        DriverError::Transport(format!("stderr: {VALUE} then exit 1")),
    );
    assert!(
        matches!(&masked, DriverError::Transport(text) if text == "stderr: [REDACTED] then exit 1"),
        "{masked:?}"
    );
    let refused = remasked_driver(
        &scrubber,
        DriverError::Transport(format!("stderr: {ANT_KEY}")),
    );
    assert_eq!(
        refused.to_string(),
        "agent transport error: stderr withheld: the walk's scrubber refused it"
    );
    let spawn = remasked_driver(&scrubber, DriverError::Spawn(format!("{ANT_KEY} {VALUE}")));
    assert!(!spawn.to_string().contains(VALUE), "{spawn}");
    assert!(!spawn.to_string().contains(ANT_KEY), "{spawn}");
    assert!(
        spawn.to_string().starts_with("agent spawn failed: "),
        "{spawn}"
    );
    assert!(
        matches!(
            remasked_driver(&scrubber, DriverError::Cancelled),
            DriverError::Cancelled
        ),
        "a variant without text is kept"
    );
}

/// MOD-10 R1 H1 on the plain path: a driver that refuses to start with a resolved value
/// in its error fails the run with the value masked in `run.failure`.
#[tokio::test]
async fn a_driver_error_holding_a_resolved_value_fails_the_run_masked() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    provider_project(&harness, &[("API_KEY", VALUE)]);
    harness.orch.script(
        "prd",
        1,
        ScriptedStep::refusing_to_start(&format!("the agent printed {VALUE} and exited")),
    );

    let refused = Box::pin(harness.dispatch(start_feat_3()))
        .await
        .expect_err("the driver refused to start");
    assert!(!refused.to_string().contains(VALUE), "{refused}");

    let run = started_run(&harness.orch).await;
    let row = harness.orch.run(run).await;
    assert_eq!(
        (row.status, row.failure.as_deref()),
        (
            RunStatus::Failed,
            Some("agent spawn failed: the agent printed [REDACTED] and exited")
        )
    );
}

/// MOD-10 R1 H1: a driver error the scrubber refuses fails the run with a fixed sentence,
/// not with an empty failure.
#[tokio::test]
async fn a_driver_error_the_scrubber_refuses_fails_the_run_with_a_sentence() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    provider_project(&harness, &[("API_KEY", VALUE)]);
    harness.orch.script(
        "prd",
        1,
        ScriptedStep::refusing_to_start(&format!("the agent printed {ANT_KEY}")),
    );

    Box::pin(harness.dispatch(start_feat_3()))
        .await
        .expect_err("the driver refused to start");

    let run = started_run(&harness.orch).await;
    assert_eq!(
        harness.orch.run(run).await.failure.as_deref(),
        Some("agent spawn failed: cause withheld: the walk's scrubber refused it")
    );
}

/// MOD-10 R1 H1 on the candidate path: the candidate's note carries the masked error.
#[tokio::test]
async fn a_candidate_driver_error_holding_a_resolved_value_is_noted_masked() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.fan_out = 2;
            }
        })
        .await;
    provider_project(&harness, &[("API_KEY", VALUE)]);
    harness.orch.script_candidate(
        "prd",
        1,
        1,
        0,
        ScriptedStep::refusing_to_start(&format!("the agent printed {VALUE} and exited")),
    );

    Box::pin(harness.dispatch(start_feat_3()))
        .await
        .expect("a group with one survivor parks for a human");

    let notes: Vec<String> = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .map(|note| note.body)
        .collect();
    assert!(notes.iter().all(|body| !body.contains(VALUE)), "{notes:?}");
    assert!(
        notes.iter().any(|body| body
            == "fan-out candidate 1 of `prd` attempt 1: agent spawn failed: the agent \
                        printed [REDACTED] and exited"),
        "{notes:?}"
    );
}

/// MOD-89 T3 (D2-D7, blueprint F-1): a session's trees are scanned for env files before
/// its driver is built. A provider project refuses unless `allow_env_files` is on; any
/// other finding is one item note per run. The fake isolator answers one scripted scan
/// per session, FIFO, and an unscripted one finds nothing.
mod env_files {
    use std::path::PathBuf;

    use chrono::TimeDelta;
    use htui_core::fixtures::ids;
    use htui_core::model::{
        Claim, NewRunStep, Note, RunId, RunMode, RunStatus, SnapshotCandidate, Status, StepId,
        StepRole, StepStatus,
    };
    use htui_core::prompt::settings::SettingKey;
    use htui_core::secret::{INFISICAL, SecretError};
    use htui_core::store::{ReadStore as _, WriteStore as _};

    use super::super::{Harness, parked_group, snapshot_of};
    use super::{
        VALUE, failing, feat_3_with_prd_ungated, key, provider_project, start_feat_3, started_run,
        step_at,
    };
    use crate::command::{CommandOutcome, EngineError};
    use crate::engine::{SessionKey, failure_text};
    use crate::isolate::{Clock as _, EnvFiles, env_files};
    use crate::status::RunFailure;

    fn found(paths: &[&str]) -> EnvFiles {
        EnvFiles {
            paths: paths.iter().map(|path| (*path).to_owned()).collect(),
            truncated: None,
        }
    }

    async fn notes(harness: &Harness) -> Vec<Note> {
        harness
            .orch
            .store
            .notes(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
    }

    /// The notes whose body is D7's warning for `files`.
    async fn warnings(harness: &Harness, files: &EnvFiles) -> Vec<Note> {
        let body = env_files::warning(files);
        notes(harness)
            .await
            .into_iter()
            .filter(|note| note.body == body)
            .collect()
    }

    /// `allow_env_files: true` merged into `FEAT-3`'s project settings.
    async fn allow_env_files(harness: &Harness) {
        let project = harness.orch.item(ids::HTUI_FEAT_3).await.project_id;
        let mut settings = harness
            .orch
            .store
            .project_settings(project)
            .await
            .expect("MemStore never fails a read")
            .filter(serde_json::Value::is_object)
            .unwrap_or_else(|| serde_json::json!({}));
        settings[SettingKey::AllowEnvFiles.key()] = serde_json::json!(true);
        harness.orch.store.set_project_settings(project, settings);
    }

    fn candidate(index: i32) -> SessionKey<'static> {
        SessionKey {
            phase: "prd",
            attempt: 1,
            fanout_index: index,
            call: 0,
        }
    }

    /// The `prd` phase fanned out to two candidates.
    async fn prd_fanned(harness: &Harness) {
        harness
            .repoint(ids::HTUI_FEAT_3, |phase| {
                if phase.name == "prd" {
                    phase.fan_out = 2;
                }
            })
            .await;
    }

    /// D3, D6, D7: the run fails with the sentence, the driver never starts, the item is
    /// not blocked. Plan delta 6: the trees, the trim record and the prompt row exist by
    /// then, so none of them is asserted absent.
    #[tokio::test]
    async fn env_files_refuse_a_provider_project_s_run_before_its_driver() {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        provider_project(&harness, &[("API_KEY", VALUE)]);
        let files = found(&[".env", "web/.env.local"]);
        harness.orch.isolator.script_env_files(files.clone());

        let walked = Box::pin(harness.dispatch(start_feat_3())).await;

        assert!(
            matches!(
                &walked,
                Err(EngineError::EnvFiles { provider, files: refused })
                    if provider == INFISICAL && *refused == files
            ),
            "the walk answers the refusal: {walked:?}"
        );
        let run = started_run(&harness.orch).await;
        let row = harness.orch.run(run).await;
        assert_eq!(
            (row.status, row.failure),
            (
                RunStatus::Failed,
                Some(env_files::refused(INFISICAL, &files))
            )
        );
        let prd = step_at(&harness.orch, run, 0).await;
        assert_eq!(prd.status, StepStatus::Failed);
        assert!(
            harness.orch.spec_for(&key("prd")).is_none(),
            "no driver.start"
        );
        assert_ne!(
            harness.orch.item(ids::HTUI_FEAT_3).await.status,
            Status::Blocked,
            "`fail_hard` never blocks the item"
        );
        assert!(
            warnings(&harness, &files).await.is_empty(),
            "a refusal is not also a warning"
        );
    }

    /// Secrets first: a run refused twice reads `secrets_refused`, and the plain walk
    /// never reaches a tree, so it never scans.
    #[tokio::test]
    async fn a_secrets_refusal_wins_over_env_files() {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        let cause = failing(&harness, SecretError::BadCredentials);
        harness.orch.isolator.script_env_files(found(&[".env"]));

        let walked = Box::pin(harness.dispatch(start_feat_3())).await;

        assert!(
            matches!(&walked, Err(EngineError::Secrets(refused)) if *refused == cause),
            "{walked:?}"
        );
        assert!(harness.orch.isolator.env_file_requests().is_empty());
    }

    /// D3, D6: a provider-less project warns: the session starts and the item gets one
    /// note via the step.
    #[tokio::test]
    async fn a_provider_less_project_s_run_proceeds_with_one_warning_note() {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        let files = found(&[".env"]);
        harness.orch.isolator.script_env_files(files.clone());

        Box::pin(harness.dispatch(start_feat_3()))
            .await
            .expect("the walk parks at prd's gate");

        assert!(harness.orch.spec_for(&key("prd")).is_some(), "prd started");
        let run = started_run(&harness.orch).await;
        let prd = step_at(&harness.orch, run, 0).await;
        let warned = warnings(&harness, &files).await;
        assert_eq!(warned.len(), 1, "{warned:?}");
        assert_eq!(
            warned[0].body,
            "env files in the session's trees: `.env`; the agent can read them"
        );
        assert_eq!(warned[0].via_step_id, Some(prd.id));
    }

    /// D6's dedupe: a second session of the same run with the same findings writes no
    /// second note.
    #[tokio::test]
    async fn a_two_phase_run_with_the_same_findings_writes_one_note() {
        let harness = Harness::new().await;
        feat_3_with_prd_ungated(&harness).await;
        let files = found(&[".env"]);
        harness.orch.isolator.script_env_files(files.clone());
        harness.orch.isolator.script_env_files(files.clone());

        Box::pin(harness.dispatch(start_feat_3()))
            .await
            .expect("the walk parks at plan's gate");

        assert!(harness.orch.spec_for(&key("prd")).is_some(), "prd ran");
        assert!(harness.orch.spec_for(&key("plan")).is_some(), "plan ran");
        assert_eq!(harness.orch.isolator.env_file_requests().len(), 2);
        let run = started_run(&harness.orch).await;
        let prd = step_at(&harness.orch, run, 0).await;
        let warned = warnings(&harness, &files).await;
        assert_eq!(warned.len(), 1, "{warned:?}");
        assert_eq!(warned[0].via_step_id, Some(prd.id));
    }

    /// D4: `allow_env_files` downgrades a provider project's refusal to the warning; the
    /// session still gets the resolved env.
    #[tokio::test]
    async fn allow_env_files_turns_the_refusal_into_the_warning() {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        provider_project(&harness, &[("API_KEY", VALUE)]);
        allow_env_files(&harness).await;
        let files = found(&[".env"]);
        harness.orch.isolator.script_env_files(files.clone());

        Box::pin(harness.dispatch(start_feat_3()))
            .await
            .expect("the walk parks at prd's gate");

        let spec = harness.orch.spec_for(&key("prd")).expect("prd started");
        assert_eq!(
            spec.env,
            std::collections::BTreeMap::from([("API_KEY".to_owned(), VALUE.to_owned())])
        );
        assert_eq!(warnings(&harness, &files).await.len(), 1);
    }

    #[tokio::test]
    async fn no_findings_no_note_no_failure() {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        provider_project(&harness, &[("API_KEY", VALUE)]);

        Box::pin(harness.dispatch(start_feat_3()))
            .await
            .expect("the walk parks at prd's gate");

        assert!(harness.orch.spec_for(&key("prd")).is_some(), "prd started");
        assert_eq!(harness.orch.isolator.env_file_requests().len(), 1);
        let notes = notes(&harness).await;
        assert!(
            notes
                .iter()
                .all(|note| !note.body.starts_with("env files in")
                    && !note.body.contains("env_files_refused")),
            "{notes:?}"
        );
    }

    /// D2: a scan that fails is logged and reads as "nothing found"; it never fails the
    /// step, even on a provider project.
    #[tokio::test]
    async fn a_scan_fault_fails_open() {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        provider_project(&harness, &[("API_KEY", VALUE)]);
        harness.orch.isolator.fail_env_files("boom");

        Box::pin(harness.dispatch(start_feat_3()))
            .await
            .expect("the walk parks at prd's gate");

        assert!(harness.orch.spec_for(&key("prd")).is_some(), "prd started");
        let run = started_run(&harness.orch).await;
        assert_eq!(harness.orch.run(run).await.failure, None);
        let notes = notes(&harness).await;
        assert!(
            notes
                .iter()
                .all(|note| !note.body.starts_with("env files in")),
            "{notes:?}"
        );
    }

    /// D2: the roots scanned are exactly what the agent can read: its `cwd` and its
    /// `extra_dirs` (plan D28).
    #[tokio::test]
    async fn the_scan_reads_the_session_s_cwd_and_extra_dirs() {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        harness
            .orch
            .isolator
            .script_extra_dirs(vec![PathBuf::from("/fake/elsewhere/docs")]);

        Box::pin(harness.dispatch(start_feat_3()))
            .await
            .expect("the walk parks at prd's gate");

        let run = started_run(&harness.orch).await;
        let prd = step_at(&harness.orch, run, 0).await;
        let spec = harness.orch.spec_for(&key("prd")).expect("prd started");
        let requests = harness.orch.isolator.env_file_requests();
        assert_eq!(
            requests.first(),
            Some(&(
                PathBuf::from(format!("/fake/trees/{run}/{}", prd.id)),
                vec![PathBuf::from("/fake/elsewhere/docs")],
            ))
        );
        assert_eq!(
            requests.first(),
            Some(&(spec.cwd, spec.extra_dirs)),
            "the session started in the trees that were scanned"
        );
    }

    /// Blueprint F-1: a fan-out whose every candidate was refused fails the run with the
    /// sentence, once: no retry, no selection, no judge, and the run is cleaned up.
    #[tokio::test]
    async fn a_fan_out_whose_candidates_are_all_refused_fails_the_run_with_the_sentence() {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        prd_fanned(&harness).await;
        provider_project(&harness, &[("API_KEY", VALUE)]);
        let files = found(&[".env"]);
        harness.orch.isolator.script_env_files(files.clone());
        harness.orch.isolator.script_env_files(files.clone());

        let outcome = Box::pin(harness.dispatch(start_feat_3()))
            .await
            .expect("a refused group is a failed run, not an engine error");

        let CommandOutcome::Started { run, rest } = outcome else {
            panic!("`StartRun` answers `Started`, not {outcome:?}");
        };
        let failure = RunFailure::EnvFilesRefused {
            provider: INFISICAL.to_owned(),
            files: files.clone(),
        };
        assert_eq!(rest.run, RunStatus::Failed);
        assert_eq!(rest.failure.as_ref(), Some(&failure));
        let row = harness.orch.run(run).await;
        assert_eq!(
            (row.status, row.failure),
            (RunStatus::Failed, Some(failure.to_string()))
        );
        let prd: Vec<_> = harness
            .orch
            .steps(run)
            .await
            .into_iter()
            .filter(|step| step.position == 0)
            .collect();
        assert_eq!(prd.len(), 2, "both candidates, no judge: {prd:?}");
        assert!(
            prd.iter()
                .all(|step| step.status == StepStatus::Failed && step.attempt == 1),
            "only attempt 1, both failed: {prd:?}"
        );
        let bodies: Vec<String> = notes(&harness)
            .await
            .into_iter()
            .map(|note| note.body)
            .collect();
        for index in 0..2 {
            assert!(
                harness.orch.spec_for(&candidate(index)).is_none(),
                "candidate {index} never started"
            );
            let noted = format!(
                "fan-out candidate {index} of `prd` attempt 1: {}",
                env_files::refused(INFISICAL, &files)
            );
            assert!(bodies.contains(&noted), "{bodies:?}");
        }
        assert_eq!(harness.orch.isolator.cleanups(), 1);
        assert_ne!(
            harness.orch.item(ids::HTUI_FEAT_3).await.status,
            Status::Blocked
        );
    }

    /// Hazard (dedupe race, accepted): concurrent candidates may both read the notes
    /// before either writes, so a fanned group leaves one note or up to one per
    /// candidate, never one per phase.
    #[tokio::test]
    async fn a_provider_less_fan_out_proceeds_with_the_warning() {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        prd_fanned(&harness).await;
        let files = found(&[".env"]);
        harness.orch.isolator.script_env_files(files.clone());
        harness.orch.isolator.script_env_files(files.clone());

        Box::pin(harness.dispatch(start_feat_3()))
            .await
            .expect("the group settles");

        for index in 0..2 {
            assert!(
                harness.orch.spec_for(&candidate(index)).is_some(),
                "candidate {index} started"
            );
        }
        let warned = warnings(&harness, &files).await.len();
        assert!((1..=2).contains(&warned), "{warned} warning notes");
    }

    /// MOD-89 review M4: a group only one of whose candidates was refused is a mixed
    /// group: the refused one fails with its note, the other starts, and the run is not
    /// failed with the sentence. The scan that meets the scripted answer is whichever
    /// candidate asks first, so the case names neither index.
    #[tokio::test]
    async fn a_fan_out_with_one_refused_candidate_routes_as_a_mixed_group() {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        prd_fanned(&harness).await;
        provider_project(&harness, &[("API_KEY", VALUE)]);
        let files = found(&[".env"]);
        harness.orch.isolator.script_env_files(files.clone());

        let outcome = Box::pin(harness.dispatch(start_feat_3()))
            .await
            .expect("a mixed group is no engine error");

        let CommandOutcome::Started { run, rest } = outcome else {
            panic!("`StartRun` answers `Started`, not {outcome:?}");
        };
        assert_ne!(rest.run, RunStatus::Failed, "{rest:?}");
        assert_eq!(rest.failure, None);
        assert_eq!(harness.orch.run(run).await.failure, None);
        let prd: Vec<_> = harness
            .orch
            .steps(run)
            .await
            .into_iter()
            .filter(|step| step.position == 0 && step.fanout_index >= 0)
            .collect();
        let refused: Vec<_> = prd
            .iter()
            .filter(|step| step.status == StepStatus::Failed)
            .collect();
        assert_eq!(refused.len(), 1, "{prd:?}");
        let refused = refused[0];
        let other = 1 - refused.fanout_index;
        assert!(
            harness
                .orch
                .spec_for(&candidate(refused.fanout_index))
                .is_none(),
            "the refused candidate never started"
        );
        assert!(
            harness.orch.spec_for(&candidate(other)).is_some(),
            "the other candidate started"
        );
        let noted = format!(
            "fan-out candidate {} of `prd` attempt 1: {}",
            refused.fanout_index,
            env_files::refused(INFISICAL, &files)
        );
        let bodies: Vec<String> = notes(&harness)
            .await
            .into_iter()
            .map(|note| note.body)
            .collect();
        assert!(bodies.contains(&noted), "{bodies:?}");
    }

    /// MOD-89 review M2: a resumed slot whose candidate 0 reached `done` before the crash
    /// and whose candidate 1 the scan then refused is a mixed group too: the fold reads
    /// the whole slot, not only the candidates this call drove, so the group routes on
    /// to selection and the run is not failed with the sentence.
    #[tokio::test]
    async fn a_resumed_slot_with_a_done_candidate_is_not_failed_by_one_refusal() {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        prd_fanned(&harness).await;
        provider_project(&harness, &[("API_KEY", VALUE)]);
        let files = found(&[".env"]);
        harness.orch.isolator.script_env_files(files.clone());
        harness_engine!(harness.orch, engine);
        let run = engine
            .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
            .await
            .expect("the graph resolves");
        let now = harness.orch.clock.now();
        assert_eq!(
            harness
                .orch
                .store
                .claim_run(
                    run,
                    harness.orch.box_id(),
                    harness.orch.owner(),
                    now,
                    TimeDelta::days(1)
                )
                .await
                .expect("MemStore claims"),
            Claim::Admitted
        );
        let snapshot = snapshot_of(&harness, run).await;
        let phase = snapshot.phases[0].clone();
        let chosen = phase.candidates[0].clone();
        // Candidate 0 ran to `done` before the crash; candidate 1 was never created.
        let done = harness
            .orch
            .store
            .create_step(NewRunStep {
                id: StepId::new(),
                run_id: run,
                position: phase.position,
                attempt: 1,
                fanout_index: 0,
                phase_name: phase.name.clone(),
                agent_id: Some(chosen.agent_id),
                model: Some(chosen.model),
                role: StepRole::Step,
                parent_step_id: None,
                node_key: None,
            })
            .await
            .expect("MemStore creates the candidate")
            .id;
        for (from, to) in [
            (StepStatus::Pending, StepStatus::Running),
            (StepStatus::Running, StepStatus::Done),
        ] {
            assert!(
                harness
                    .orch
                    .store
                    .transition_step(done, from, to, now)
                    .await
                    .expect("MemStore moves the candidate")
            );
        }
        let row = harness.orch.run(run).await;

        let rest = Box::pin(engine.drive_group(&row, &snapshot, &phase, 1))
            .await
            .expect("a refused candidate is no engine error");

        assert_eq!(rest, None, "the mixed group routes on to selection");
        let after = harness.orch.run(run).await;
        assert_eq!((after.status, after.failure), (RunStatus::Running, None));
        let slot: Vec<_> = harness
            .orch
            .steps(run)
            .await
            .into_iter()
            .filter(|step| step.position == 0)
            .map(|step| (step.fanout_index, step.status))
            .collect();
        assert_eq!(
            slot,
            [(0, StepStatus::Done), (1, StepStatus::Failed)],
            "only the re-run candidate failed"
        );
        assert!(harness.orch.spec_for(&candidate(1)).is_none());
    }

    /// MOD-89 review M3: `fail_candidate` answers whether it moved the row, so a refusal
    /// is reported to the fold only when this call failed the candidate. A row another
    /// process already moved (plan D17) is left alone, gets no note, and answers `false`.
    #[tokio::test]
    async fn fail_candidate_answers_whether_it_moved_the_row() {
        let harness = Harness::new().await;
        let (run, [settled, _]) = parked_group(&harness).await;
        let row = harness.orch.run(run).await;
        let snapshot = snapshot_of(&harness, run).await;
        let phase = &snapshot.phases[0];
        let step_of = |id: StepId| {
            let orch = &harness.orch;
            async move {
                orch.steps(run)
                    .await
                    .into_iter()
                    .find(|step| step.id == id)
                    .expect("the step exists")
            }
        };
        let before = notes(&harness).await.len();
        harness_engine!(harness.orch, engine);

        let lost = step_of(settled).await;
        assert_ne!(lost.status, StepStatus::Running);
        assert!(
            !engine
                .fail_candidate(&row, phase, &lost, "too late")
                .await
                .expect("a lost compare-and-set is no error"),
            "the row was not this call's to move"
        );
        assert_eq!(notes(&harness).await.len(), before, "and gets no note");

        let live = harness
            .orch
            .store
            .create_step(NewRunStep {
                id: StepId::new(),
                run_id: run,
                position: lost.position,
                attempt: lost.attempt + 1,
                fanout_index: 0,
                phase_name: lost.phase_name.clone(),
                agent_id: lost.agent_id,
                model: lost.model.clone(),
                role: StepRole::Step,
                parent_step_id: None,
                node_key: None,
            })
            .await
            .expect("MemStore creates the step")
            .id;
        assert!(
            harness
                .orch
                .store
                .transition_step(
                    live,
                    StepStatus::Pending,
                    StepStatus::Running,
                    harness.orch.clock.now()
                )
                .await
                .expect("MemStore moves the step")
        );
        assert!(
            engine
                .fail_candidate(&row, phase, &step_of(live).await, "refused")
                .await
                .expect("the failure writes"),
            "a `running` row is this call's to fail"
        );
        assert_eq!(step_of(live).await.status, StepStatus::Failed);
        assert_eq!(notes(&harness).await.len(), before + 1);
    }

    /// MOD-139 M2 T3 (review M3's rule on parts): a part refusal ends the run only when
    /// this call failed the part. A row another process already moved (plan D17) is left
    /// alone, gets no note, and the round reads it as settled.
    #[tokio::test]
    async fn refuse_part_ends_the_run_only_on_its_own_refusal() {
        let harness = Harness::new().await;
        let (run, [settled, _]) = parked_group(&harness).await;
        let row = harness.orch.run(run).await;
        let snapshot = snapshot_of(&harness, run).await;
        let phase = &snapshot.phases[0];
        let step_of = |id: StepId| {
            let orch = &harness.orch;
            async move {
                orch.steps(run)
                    .await
                    .into_iter()
                    .find(|step| step.id == id)
                    .expect("the step exists")
            }
        };
        let before = notes(&harness).await.len();
        harness_engine!(harness.orch, engine);

        let lost = step_of(settled).await;
        assert_ne!(lost.status, StepStatus::Running);
        let outcome = engine
            .refuse_part(&row, phase, &lost, "too late".to_owned(), None, false)
            .await
            .expect("a lost compare-and-set is no error");
        assert!(
            matches!(outcome, crate::engine::PartOutcome::Settled),
            "the row was not this call's to refuse: {outcome:?}"
        );
        assert_eq!(notes(&harness).await.len(), before, "and gets no note");

        let live = harness
            .orch
            .store
            .create_step(NewRunStep {
                id: StepId::new(),
                run_id: run,
                position: lost.position,
                attempt: lost.attempt + 1,
                fanout_index: 0,
                phase_name: lost.phase_name.clone(),
                agent_id: lost.agent_id,
                model: lost.model.clone(),
                role: StepRole::Step,
                parent_step_id: None,
                node_key: None,
            })
            .await
            .expect("MemStore creates the step")
            .id;
        assert!(
            harness
                .orch
                .store
                .transition_step(
                    live,
                    StepStatus::Pending,
                    StepStatus::Running,
                    harness.orch.clock.now()
                )
                .await
                .expect("MemStore moves the step")
        );
        let outcome = engine
            .refuse_part(
                &row,
                phase,
                &step_of(live).await,
                "refused".to_owned(),
                None,
                false,
            )
            .await
            .expect("the failure writes");
        assert!(
            matches!(outcome, crate::engine::PartOutcome::Refused { step, .. } if step == live),
            "a `running` row is this call's to refuse: {outcome:?}"
        );
        assert_eq!(step_of(live).await.status, StepStatus::Failed);
        assert_eq!(notes(&harness).await.len(), before + 1);
    }

    /// MOD-89 review L5 (MOD-42 I-6): a cancel that lands while the trees are scanned owns
    /// the terminal status: the walk answers `Cancelled`, not the refusal it also met.
    #[tokio::test]
    async fn a_cancel_during_the_scan_wins_over_the_refusal() {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        provider_project(&harness, &[("API_KEY", VALUE)]);
        harness.orch.isolator.script_env_files(found(&[".env"]));
        harness
            .orch
            .cancel_walks_during_env_files(std::time::Duration::from_secs(1));

        let walked = Box::pin(harness.dispatch(start_feat_3())).await;

        let run = started_run(&harness.orch).await;
        assert!(
            matches!(&walked, Err(EngineError::Cancelled { run: stopped }) if *stopped == run),
            "the walk answers the cancel: {walked:?}"
        );
        assert_eq!(harness.orch.isolator.env_file_requests().len(), 1);
        assert!(
            harness
                .orch
                .run(run)
                .await
                .failure
                .is_none_or(|failure| !failure.contains("env_files_refused")),
            "the refusal is not the run's failure"
        );
        assert!(
            harness.orch.spec_for(&key("prd")).is_none(),
            "no driver.start"
        );
    }

    /// MOD-89 review L12 (D6): the dedupe is per run: a second run on the same item with
    /// the same findings writes its own warning note, via its own step.
    #[tokio::test]
    async fn a_second_run_on_the_item_writes_its_own_warning_note() {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        let files = found(&[".env"]);
        harness.orch.isolator.script_env_files(files.clone());
        harness.orch.isolator.script_env_files(files.clone());

        Box::pin(harness.dispatch(start_feat_3()))
            .await
            .expect("the first walk parks at prd's gate");
        let first = started_run(&harness.orch).await;
        harness
            .orch
            .store
            .finish_run(first, RunStatus::Cancelled, None, harness.orch.clock.now())
            .await
            .expect("the parked run is cancellable");
        Box::pin(harness.dispatch(start_feat_3()))
            .await
            .expect("the second walk parks at prd's gate");

        let runs: Vec<RunId> = harness
            .orch
            .store
            .runs(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .map(|run| run.id)
            .filter(|run| *run != ids::RUN_2)
            .collect();
        assert_eq!(runs.len(), 2, "{runs:?}");
        let mut via = Vec::new();
        for run in runs {
            via.push(step_at(&harness.orch, run, 0).await.id);
        }
        let mut warned: Vec<_> = warnings(&harness, &files)
            .await
            .into_iter()
            .filter_map(|note| note.via_step_id)
            .collect();
        warned.sort();
        via.sort();
        assert_eq!(warned, via, "one note per run, each via its own prd step");
    }

    /// MOD-89 review L12: secrets first on a fan-out too: the group fails before a token
    /// with `secrets_refused`, and no candidate's trees are ever scanned.
    #[tokio::test]
    async fn a_secrets_refusal_wins_over_env_files_on_a_fan_out() {
        let harness = Harness::new().await;
        harness.free_feat_3().await;
        prd_fanned(&harness).await;
        let cause = failing(&harness, SecretError::BadCredentials);
        harness.orch.isolator.script_env_files(found(&[".env"]));
        harness.orch.isolator.script_env_files(found(&[".env"]));

        let outcome = Box::pin(harness.dispatch(start_feat_3()))
            .await
            .expect("a refused group is a failed run, not an engine error");

        let CommandOutcome::Started { rest, .. } = outcome else {
            panic!("`StartRun` answers `Started`, not {outcome:?}");
        };
        assert_eq!(rest.run, RunStatus::Failed);
        assert_eq!(rest.failure, Some(RunFailure::SecretsRefused { cause }));
        assert!(harness.orch.isolator.env_file_requests().is_empty());
    }

    /// D6, D7: the refusal is typed, and its sentence names the setting that clears it
    /// by the registry's own key, so the two cannot drift apart.
    #[test]
    fn failure_text_types_an_env_files_refusal() {
        let files = found(&[".env"]);
        let err = EngineError::EnvFiles {
            provider: INFISICAL.to_owned(),
            files: files.clone(),
        };
        let typed = RunFailure::EnvFilesRefused {
            provider: INFISICAL.to_owned(),
            files,
        }
        .to_string();
        assert_eq!(failure_text("prd", &err), typed);
        assert_eq!(err.to_string(), typed);
        assert!(
            typed.contains(&format!("set {}.", SettingKey::AllowEnvFiles.key())),
            "{typed}"
        );
    }
}
