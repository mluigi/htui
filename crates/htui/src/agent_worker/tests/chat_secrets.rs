//! A chat on a provider project: the resolved env, the refusals and the masking of echoes.

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use htui_agent::conformance::{Script, ScriptEvent};
use htui_agent::driver::{AgentSessionRef, SessionSpec};
use htui_agent::error::DriverError;
use htui_agent::event::{DoneEvent, DriverEvent, StopReason, TextChunk};
use htui_core::fixtures::ids;
use htui_core::model::{EventKind, StepId};
use htui_core::prompt::scrub_section;
use htui_core::scrub::{MinimalScrubber, Scrubber as _};
use htui_core::secret::fake::{FakeSecretProvider, FakeSecretSource};
use htui_core::secret::{
    INFISICAL, SecretError, SecretFuture, SecretProvider, SecretSource, project_scope,
};
use htui_core::store::{MemStore, ReadStore as _};
use htui_orch::OpeningPath;
use htui_orch::fake::FakeToolHost;
use tokio::sync::{Notify, mpsc};

use super::{
    SpecSlot, attach_and_await, attach_and_end, end_after_turn as end, envelope,
    fixture_with_failing_starts, fixture_with_spec_spy, help, help_script, promote_addr, promoted,
    run, run_help, run_of, scope, start, starts_of,
};
use crate::agent_worker::{PROMOTE_STEP, Served};
use crate::store_worker::{ChatFrame, ReplyEnvelope, RequestEnvelope, StoreReply};

/// A scope `SecretScope::parse` accepts.
const SCOPE: &str = r#"{"project_id":"p1","environment":"dev","path":"/"}"#;

/// A resolved value long enough to be masked and shaped like no credential, so a refusal
/// can never stand in for a mask (blueprint §D fixture rule).
const VALUE: &str = "zq7-resolved-value-0123456789";

/// One turn: the agent says `text`, then ends it.
fn echo(text: &str) -> Script {
    Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
            text: text.to_owned(),
            message_id: Some("m1".to_owned()),
        })),
        ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })),
    ])
}

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

/// A source whose provider resolves `pairs`.
fn resolving(pairs: &[(&str, &str)]) -> Arc<FakeSecretSource> {
    Arc::new(FakeSecretSource::new(Arc::new(
        FakeSecretProvider::resolving(pairs),
    )))
}

/// `PROJECT_HTUI` names `provider` (with a valid scope either way).
fn plant(store: &MemStore, provider: Option<&str>) {
    store.set_project_secret_columns(ids::PROJECT_HTUI, provider, Some(SCOPE));
}

fn spec_of(slot: &SpecSlot) -> Option<SessionSpec> {
    slot.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

fn handoff() -> OpeningPath {
    OpeningPath::Handoff {
        text: "pick up where the step stopped".to_owned(),
        digest: "d-handoff".to_owned(),
    }
}

/// Every row of `step`'s log, as `Debug` text (payload and raw included).
async fn rows(store: &MemStore, step: StepId) -> Vec<String> {
    store
        .step_events(step)
        .await
        .expect("the log reads")
        .unwrap_or_default()
        .iter()
        .map(|row| format!("{row:?}"))
        .collect()
}

/// The text of `step`'s `assistant_text` rows, joined.
async fn assistant_text(store: &MemStore, step: StepId) -> String {
    store
        .step_events(step)
        .await
        .expect("the log reads")
        .unwrap_or_default()
        .iter()
        .filter(|row| row.kind == EventKind::AssistantText)
        .filter_map(|row| row.payload["text"].as_str().map(str::to_owned))
        .collect()
}

/// The stream's replies (the `ChatStart`'s own address, seq 7).
fn stream(replies: &[ReplyEnvelope]) -> Vec<&StoreReply> {
    replies
        .iter()
        .filter(|reply| reply.seq == 7)
        .map(|reply| &reply.reply)
        .collect()
}

/// Whether `replies` is exactly a refusal of `request` with `sentence`: the `Failed` that
/// clears the pending start, then the stream's own `Failed`, as a start failure answers.
fn is_refusal(replies: &[&StoreReply], request: &str, sentence: &str) -> bool {
    matches!(
        replies,
        [
            StoreReply::Failed { request: named, message },
            StoreReply::Chat(ChatFrame::Failed { message: streamed }),
        ] if *named == request && message == sentence && streamed == sentence
    )
}

#[tokio::test]
async fn a_chat_on_a_provider_project_gets_the_env_and_masks_its_echo() {
    let (store, backend, runtime, agent_id, slot) =
        fixture_with_spec_spy(echo(&format!("the key is {VALUE}")), None).await;
    plant(&store, Some(INFISICAL));
    let source = resolving(&[("API_KEY", VALUE)]);
    let mut runtime = runtime.with_secret_source(source.clone());
    let active = store.active_runs(&scope()).await.expect("count");

    let (step_id, replies) = run(&mut runtime, &backend, start(agent_id, "echo the key")).await;

    assert!(
        matches!(
            stream(&replies).first(),
            Some(StoreReply::ChatAccepted { .. })
        ),
        "the chat started: {replies:?}"
    );
    assert_eq!(source.calls(), 1, "one resolution per chat");
    let spec = spec_of(&slot).expect("the session started");
    assert_eq!(
        spec.env,
        map(&[("API_KEY", VALUE)]),
        "the env is the resolved map, exactly (R-SEC-2)"
    );
    let rows = rows(&store, step_id).await;
    assert!(
        rows.iter().any(|row| row.contains("[REDACTED]")),
        "the echo is stored masked: {rows:?}"
    );
    assert!(
        rows.iter().all(|row| !row.contains(VALUE)),
        "no row holds the value"
    );
    assert!(
        !format!("{replies:?}").contains(VALUE),
        "no frame the tab is sent holds it either"
    );
    assert!(
        store
            .run(run_of(step_id))
            .await
            .expect("the read answers")
            .is_some(),
        "the deferred run was written"
    );
    assert_eq!(
        store.active_runs(&scope()).await.expect("count"),
        active,
        "and closed when the chat ended"
    );
}

#[tokio::test]
async fn a_refused_chat_writes_no_run_and_answers_the_sentence() {
    let (store, backend, runtime, agent_id, slot) =
        fixture_with_spec_spy(echo("never said"), None).await;
    plant(&store, Some(INFISICAL));
    let source = Arc::new(FakeSecretSource::failing(SecretError::NoIdentity));
    let mut runtime = runtime.with_secret_source(source.clone());
    let active = store.active_runs(&scope()).await.expect("count");

    let (step_id, replies) = run(&mut runtime, &backend, start(agent_id, "hello")).await;

    let sentence = SecretError::NoIdentity.refusal();
    assert!(
        is_refusal(&stream(&replies), "chat_start", &sentence),
        "the start is refused with the run's sentence: {replies:?}"
    );
    assert_eq!(source.calls(), 1);
    assert!(spec_of(&slot).is_none(), "no session was started");
    assert!(
        store
            .run(run_of(step_id))
            .await
            .expect("the read answers")
            .is_none(),
        "no run row is left behind (D13)"
    );
    assert!(
        rows(&store, step_id).await.is_empty(),
        "and no log for its step"
    );
    assert_eq!(store.active_runs(&scope()).await.expect("count"), active);
}

/// Both arms, each on its own fixture: the fake factory hands out one scripted driver,
/// and `driver_for` runs before the column check on both.
#[tokio::test]
async fn a_column_fault_refuses_the_chat_on_the_serve_arm() {
    for promotion in [false, true] {
        let (store, backend, runtime, agent_id, slot) =
            fixture_with_spec_spy(echo("never said"), None).await;
        plant(&store, Some("vault"));
        let source = resolving(&[("API_KEY", VALUE)]);
        let tools = Arc::new(FakeToolHost::default());
        let mut runtime = runtime
            .with_tool_host(tools.clone())
            .with_secret_source(source.clone());
        let project = store
            .project(ids::PROJECT_HTUI)
            .await
            .expect("the read answers")
            .expect("the fixture project");
        let sentence = project_scope(&project)
            .expect_err("`vault` is no provider of this build")
            .refusal();
        let active = store.active_runs(&scope()).await.expect("count");
        let (tx, _rx) = mpsc::unbounded_channel();

        let (served, expected) = if promotion {
            let served = runtime
                .attach_promoted(&backend, &tx, promote_addr(), promoted(agent_id, handoff()))
                .await;
            (served, PROMOTE_STEP)
        } else {
            let served = runtime
                .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
                .await;
            (served, "chat_start")
        };
        match served {
            Served::Reply(StoreReply::Failed { request, message }) => {
                assert_eq!(request, expected);
                assert_eq!(message, sentence);
            }
            other => panic!("a column fault answers on the arm: {other:?}"),
        }

        assert_eq!(source.calls(), 0, "the source is never asked");
        assert!(tools.opened().is_empty(), "no lease was opened");
        assert!(runtime.live_steps().is_empty(), "no chat is live");
        assert!(spec_of(&slot).is_none(), "no session was started");
        assert_eq!(store.active_runs(&scope()).await.expect("count"), active);
    }
}

#[tokio::test]
async fn a_provider_less_chat_never_touches_the_source_and_writes_its_run_inline() {
    let (store, backend, runtime, agent_id, slot) =
        fixture_with_spec_spy(echo("hello"), None).await;
    // The provider column is the switch (D12): a scope alone means nothing.
    store.set_project_secret_columns(ids::PROJECT_HTUI, None, Some("not a scope"));
    let source = resolving(&[("API_KEY", VALUE)]);
    let mut runtime = runtime.with_secret_source(source.clone());
    let (tx, rx) = mpsc::unbounded_channel();

    let Served::Start { step_id, task } = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await
    else {
        panic!("a provider-less chat starts")
    };
    assert!(
        store
            .run(run_of(step_id))
            .await
            .expect("the read answers")
            .is_some(),
        "its run is written on the serve arm, as before MOD-10"
    );
    let replies = end(&mut runtime, &backend, (tx, rx), step_id, task).await;

    assert!(
        matches!(
            stream(&replies).first(),
            Some(StoreReply::ChatAccepted { .. })
        ),
        "{replies:?}"
    );
    assert_eq!(source.calls(), 0, "the source is never asked");
    assert!(
        spec_of(&slot).expect("the session started").env.is_empty(),
        "and the env stays empty"
    );
}

/// A source that answers only once the test opens its gate.
#[derive(Debug)]
struct Gated {
    gate: Arc<Notify>,
    provider: Arc<dyn SecretProvider>,
}

impl SecretSource for Gated {
    fn provider(&self) -> SecretFuture<'_, Arc<dyn SecretProvider>> {
        Box::pin(async move {
            self.gate.notified().await;
            Ok(Arc::clone(&self.provider))
        })
    }
}

/// Blueprint A-12, H-10: `serve` is awaited on the store loop's arm, so it must answer
/// without waiting on the source; the resolution and the run's write are the task's.
#[tokio::test]
async fn chat_resolution_runs_in_the_chat_task_not_on_the_serve_arm() {
    let (store, backend, runtime, agent_id, slot) =
        fixture_with_spec_spy(echo("hello"), None).await;
    plant(&store, Some(INFISICAL));
    let gate = Arc::new(Notify::new());
    let provider = Arc::new(FakeSecretProvider::resolving(&[("API_KEY", VALUE)]));
    let mut runtime = runtime.with_secret_source(Arc::new(Gated {
        gate: Arc::clone(&gate),
        provider: provider.clone(),
    }));
    let (tx, rx) = mpsc::unbounded_channel();
    let request: RequestEnvelope = envelope(7, start(agent_id, "hello"));

    let served = tokio::time::timeout(
        Duration::from_secs(10),
        runtime.serve(&backend, &tx, &request),
    )
    .await
    .expect("serve answers without waiting on the source");
    let Served::Start { step_id, task } = served else {
        panic!("a provider project's chat starts its task: {served:?}")
    };
    assert_eq!(provider.resolves(), 0, "nothing was resolved on the arm");
    assert!(
        store
            .run(run_of(step_id))
            .await
            .expect("the read answers")
            .is_none(),
        "the run is written after the resolution, by the task"
    );

    gate.notify_one();
    let replies = end(&mut runtime, &backend, (tx, rx), step_id, task).await;

    assert!(
        matches!(
            stream(&replies).first(),
            Some(StoreReply::ChatAccepted { .. })
        ),
        "{replies:?}"
    );
    assert_eq!(provider.resolves(), 1);
    assert!(
        store
            .run(run_of(step_id))
            .await
            .expect("the read answers")
            .is_some(),
        "the task wrote the run"
    );
    assert_eq!(
        spec_of(&slot).expect("the session started").env,
        map(&[("API_KEY", VALUE)])
    );
}

/// D11 for chats: the scrubber is `from_resolved` over the env's own map, so a value below
/// the masking floor is injected and left as is, and a long one is masked.
///
/// The agent echoes the `"…\n"` value twice: whole, and without its trailing newline (the
/// D17 form, blueprint §D.6). The persisted text must be exactly what
/// `MinimalScrubber::from_resolved` over the same map makes of the echo, so whatever forms
/// `from_resolved` masks, the chat masks too. The literal §D.6 assertion that the
/// newline-free echo is masked is `a_newline_free_echo_of_a_newline_value_is_masked`.
#[tokio::test]
async fn the_chat_scrubber_is_built_from_the_resolved_map() {
    const PIN: &str = "q7z";
    let cert = format!("{VALUE}\n");
    let said = format!("pin {PIN} cert {cert}end bare {VALUE}.");
    let (store, backend, runtime, agent_id, slot) = fixture_with_spec_spy(echo(&said), None).await;
    plant(&store, Some(INFISICAL));
    let mut runtime = runtime.with_secret_source(resolving(&[("PIN", PIN), ("CERT", &cert)]));

    let (step_id, _replies) = run(&mut runtime, &backend, start(agent_id, "go")).await;

    let env = map(&[("PIN", PIN), ("CERT", &cert)]);
    assert_eq!(
        spec_of(&slot).expect("the session started").env,
        env,
        "both values are injected, the short one too"
    );
    let mut expected = serde_json::Value::String(said);
    MinimalScrubber::from_resolved(&env)
        .0
        .scrub(&mut expected)
        .expect("the echo is credential-free");
    let text = assistant_text(&store, step_id).await;
    assert_eq!(
        Some(text.as_str()),
        expected.as_str(),
        "the chat masks what from_resolved over the env masks"
    );
    assert!(
        text.contains(&format!("pin {PIN} cert")),
        "a value below the floor is not masked: {text:?}"
    );
    assert!(
        text.contains("cert [REDACTED]end"),
        "the long value is masked: {text:?}"
    );
}

/// Blueprint §D.6, literally: a resolved `"…\n"` value echoed without its trailing newline
/// is masked on the chat path, through T1's D17 trimmed form in
/// `MinimalScrubber::from_resolved`.
#[tokio::test]
async fn a_newline_free_echo_of_a_newline_value_is_masked() {
    let cert = format!("{VALUE}\n");
    let (store, backend, runtime, agent_id, _slot) =
        fixture_with_spec_spy(echo(&format!("cert {VALUE}end")), None).await;
    plant(&store, Some(INFISICAL));
    let mut runtime = runtime.with_secret_source(resolving(&[("CERT", &cert)]));

    let (step_id, _replies) = run(&mut runtime, &backend, start(agent_id, "go")).await;

    let text = assistant_text(&store, step_id).await;
    assert_eq!(text, "cert [REDACTED]end");
    assert!(!text.contains(VALUE), "{text:?}");
}

#[tokio::test]
async fn a_promoted_chat_on_a_provider_project_gets_the_env() {
    let (store, backend, runtime, agent_id, slot) =
        fixture_with_spec_spy(echo(&format!("the key is {VALUE}")), None).await;
    plant(&store, Some(INFISICAL));
    let source = resolving(&[("API_KEY", VALUE)]);
    let mut runtime = runtime.with_secret_source(source.clone());

    let replies = attach_and_end(
        &mut runtime,
        &backend,
        promoted(agent_id, handoff()),
        async |_| {},
    )
    .await;

    assert!(
        replies
            .iter()
            .any(|reply| matches!(reply.reply, StoreReply::ChatAccepted { .. })),
        "the promoted chat started: {replies:?}"
    );
    assert_eq!(source.calls(), 1);
    assert_eq!(
        spec_of(&slot).expect("the session started").env,
        map(&[("API_KEY", VALUE)])
    );
    let rows = rows(&store, ids::STEP_PLAN).await;
    assert!(
        rows.iter().any(|row| row.contains("[REDACTED]")),
        "the echo is stored masked: {rows:?}"
    );
    assert!(rows.iter().all(|row| !row.contains(VALUE)));
}

#[tokio::test]
async fn a_refused_promotion_starts_no_session() {
    let (store, backend, runtime, agent_id, slot) =
        fixture_with_spec_spy(echo("never said"), None).await;
    plant(&store, Some(INFISICAL));
    let source = Arc::new(FakeSecretSource::failing(SecretError::BadCredentials));
    let mut runtime = runtime.with_secret_source(source.clone());
    let before = rows(&store, ids::STEP_PLAN).await;
    let run_before = store
        .run(ids::RUN_1)
        .await
        .expect("the read answers")
        .expect("the fixture's run");

    let replies = attach_and_await(&mut runtime, &backend, promoted(agent_id, handoff())).await;

    let sentence = SecretError::BadCredentials.refusal();
    assert!(
        is_refusal(&stream(&replies), PROMOTE_STEP, &sentence),
        "the promotion is refused with the run's sentence: {replies:?}"
    );
    assert_eq!(source.calls(), 1);
    assert!(spec_of(&slot).is_none(), "no session was started");
    assert_eq!(
        rows(&store, ids::STEP_PLAN).await,
        before,
        "the step's log is untouched"
    );
    let run_after = store
        .run(ids::RUN_1)
        .await
        .expect("the read answers")
        .expect("the fixture's run");
    assert_eq!(run_after.status, run_before.status, "and so is its run");
}

/// The text of the stream's local `prompt` frame.
fn prompt_frame(replies: &[ReplyEnvelope]) -> Option<String> {
    replies.iter().find_map(|reply| match &reply.reply {
        StoreReply::Chat(ChatFrame::Event(envelope)) if reply.seq == 7 => match &envelope.event {
            DriverEvent::Other(other) if other.update == "prompt" => {
                other.body["text"].as_str().map(str::to_owned)
            }
            _ => None,
        },
        _ => None,
    })
}

/// The `text` of every `kind` row in `step`'s log.
async fn texts(store: &MemStore, step: StepId, kind: EventKind) -> Vec<String> {
    store
        .step_events(step)
        .await
        .expect("the log reads")
        .unwrap_or_default()
        .iter()
        .filter(|row| row.kind == kind)
        .filter_map(|row| row.payload["text"].as_str().map(str::to_owned))
        .collect()
}

/// MOD-86 D7: a provider project's resolved values are known only in `run_chat`, so the
/// opening is scrubbed there with the resolved scrubber before the driver starts: the
/// driver, the `prompt` row and the tab's frame all carry the masked copy.
#[tokio::test]
async fn a_provider_chat_masks_its_resolved_value_before_sending() {
    let (store, backend, runtime, agent_id, starts) =
        fixture_with_failing_starts(echo("ok"), Vec::new()).await;
    plant(&store, Some(INFISICAL));
    let mut runtime = runtime.with_secret_source(resolving(&[("API_KEY", VALUE)]));

    let (step_id, replies) = run(
        &mut runtime,
        &backend,
        start(agent_id, &format!("use {VALUE}")),
    )
    .await;

    let starts = starts_of(&starts);
    assert_eq!(starts.len(), 1, "one start");
    assert_eq!(starts[0].1, "use [REDACTED]");
    assert_eq!(
        starts[0].0.env,
        map(&[("API_KEY", VALUE)]),
        "the env is still the resolved map"
    );
    assert_eq!(
        texts(&store, step_id, EventKind::Prompt).await,
        ["use [REDACTED]"]
    );
    assert_eq!(prompt_frame(&replies).as_deref(), Some("use [REDACTED]"));
    let rows = rows(&store, step_id).await;
    assert!(
        rows.iter().all(|row| !row.contains(VALUE)),
        "no row holds the value"
    );
    assert!(!format!("{replies:?}").contains(VALUE), "no frame holds it");
}

/// MOD-86 D7 (blueprint H-9): masking can expose a credential prefix glued to a resolved
/// value, so `run_chat`'s pass can refuse what `start`'s accepted. The refusal answers as
/// D13's does: no session, and a provider chat's deferred run is never written.
#[tokio::test]
async fn a_provider_chat_whose_opening_is_refused_writes_no_run() {
    let prompt = format!("{VALUE}ghp_{}", "A1b2".repeat(9));
    assert!(
        scrub_section(
            &MinimalScrubber::from_resolved(&BTreeMap::new()).0,
            &prompt,
            "prompt"
        )
        .is_ok(),
        "unmasked, the key is no token start, so `start` accepts it"
    );
    let (store, backend, runtime, agent_id, starts) =
        fixture_with_failing_starts(echo("ok"), Vec::new()).await;
    plant(&store, Some(INFISICAL));
    let source = resolving(&[("API_KEY", VALUE)]);
    let mut runtime = runtime.with_secret_source(source.clone());
    let active = store.active_runs(&scope()).await.expect("count");

    let (step_id, replies) = run(&mut runtime, &backend, start(agent_id, &prompt)).await;

    assert!(
        is_refusal(
            &stream(&replies),
            "chat_start",
            "not sent: the prompt matches the github_token rule"
        ),
        "{replies:?}"
    );
    assert!(starts_of(&starts).is_empty(), "no session was started");
    assert!(
        store
            .run(run_of(step_id))
            .await
            .expect("the read answers")
            .is_none(),
        "no run was written"
    );
    assert!(rows(&store, step_id).await.is_empty(), "no row either");
    assert_eq!(store.active_runs(&scope()).await.expect("count"), active);
    assert_eq!(source.calls(), 1);
}

/// MOD-86 D7: a promoted step's opening is scrubbed with the resolved scrubber too.
#[tokio::test]
async fn a_promoted_opening_is_masked_with_the_resolved_value() {
    let (store, backend, runtime, agent_id, starts) =
        fixture_with_failing_starts(echo("ok"), Vec::new()).await;
    plant(&store, Some(INFISICAL));
    let mut runtime = runtime.with_secret_source(resolving(&[("API_KEY", VALUE)]));

    let replies = attach_and_end(
        &mut runtime,
        &backend,
        promoted(
            agent_id,
            OpeningPath::Handoff {
                text: format!("use {VALUE}"),
                digest: "d-handoff".to_owned(),
            },
        ),
        async |_| {},
    )
    .await;

    let starts = starts_of(&starts);
    assert_eq!(starts.len(), 1, "one start");
    assert_eq!(starts[0].1, "use [REDACTED]");
    assert_eq!(
        texts(&store, ids::STEP_PLAN, EventKind::FollowUp)
            .await
            .last()
            .map(String::as_str),
        Some("use [REDACTED]")
    );
    assert!(
        replies.iter().any(|reply| matches!(
            &reply.reply,
            StoreReply::Chat(ChatFrame::Event(envelope))
                if matches!(&envelope.event, DriverEvent::Other(other)
                    if other.update == "follow_up"
                        && other.body["text"] == "use [REDACTED]")
        )),
        "the opening's frame is masked: {replies:?}"
    );
    assert!(
        !format!("{replies:?}").contains(VALUE),
        "no frame holds the value"
    );
}

/// MOD-86 blueprint A-4: a help on a provider project resolves its secrets in `run_chat`,
/// after `start` scrubbed its prompt without them, so `run_chat`'s opening pass runs in
/// every mode: a resolved value in the edited body reaches the help's driver masked.
#[tokio::test]
async fn a_provider_help_masks_its_resolved_value_before_sending() {
    let (store, backend, runtime, agent_id, starts) =
        fixture_with_failing_starts(help_script(), Vec::new()).await;
    plant(&store, Some(INFISICAL));
    let mut runtime = runtime.with_secret_source(resolving(&[("API_KEY", VALUE)]));

    let (step_id, replies) = run_help(
        &mut runtime,
        &backend,
        help(agent_id, &format!("pw {VALUE}\n"), "tidy it"),
    )
    .await;

    let starts = starts_of(&starts);
    assert_eq!(starts.len(), 1, "one start");
    assert!(
        starts[0].1.contains("pw [REDACTED]"),
        "the body is masked: {:?}",
        starts[0].1
    );
    assert!(!starts[0].1.contains(VALUE), "the driver saw the value");
    assert!(
        rows(&store, step_id)
            .await
            .iter()
            .all(|row| !row.contains(VALUE)),
        "no row holds the value"
    );
    assert!(!format!("{replies:?}").contains(VALUE), "no frame holds it");
}

/// MOD-86 D7 (review R1 L-2): a failed resume's handoff that scrubs clean is sent
/// masked: the second start, the opening's `follow_up` row and its frame all carry the
/// masked copy. On a provider project, because only a resolved env reaches a promotion's
/// scrubber (`with_session_env` seeds `start`, which a promotion does not pass through).
#[tokio::test]
async fn a_fallback_handoff_is_masked_before_it_is_sent() {
    let (store, backend, runtime, agent_id, starts) =
        fixture_with_failing_starts(echo("ok"), vec![DriverError::Transport("gone".to_owned())])
            .await;
    plant(&store, Some(INFISICAL));
    let mut runtime = runtime.with_secret_source(resolving(&[("API_KEY", VALUE)]));
    let path = OpeningPath::Resume {
        session_ref: AgentSessionRef::new("banner-1"),
        text: htui_orch::promote::RESUME_OPENING.to_owned(),
        fallback: Some(htui_orch::HandoffText {
            text: format!("use {VALUE}"),
            digest: "d".to_owned(),
        }),
    };

    let replies = attach_and_end(
        &mut runtime,
        &backend,
        promoted(agent_id, path),
        async |_| {},
    )
    .await;

    let starts = starts_of(&starts);
    assert_eq!(starts.len(), 2, "the resume, then the handoff");
    assert_eq!(starts[1].1, "use [REDACTED]");
    assert_eq!(
        texts(&store, ids::STEP_PLAN, EventKind::FollowUp)
            .await
            .last()
            .map(String::as_str),
        Some("use [REDACTED]")
    );
    assert!(
        replies.iter().any(|reply| matches!(
            &reply.reply,
            StoreReply::Chat(ChatFrame::Event(envelope))
                if matches!(&envelope.event, DriverEvent::Other(other)
                    if other.update == "follow_up"
                        && other.body["text"] == "use [REDACTED]")
        )),
        "the opening's frame is masked: {replies:?}"
    );
    assert!(
        !format!("{replies:?}").contains(VALUE),
        "no frame holds the value"
    );
    assert!(
        rows(&store, ids::STEP_PLAN)
            .await
            .iter()
            .all(|row| !row.contains(VALUE)),
        "no row holds it"
    );
}
