//! The staleness re-probe of an ACP row and the probe reply.

use super::*;

/// A registry row last edited at `updated_at`.
///
/// The staleness cases pin `agent.updated_at` rather than taking [`fake_row`]'s demo timestamp
/// as given: that constant is fixed in the calendar and these cases are relative to `now`, so
/// a row whose edit time is stated in the case is the only one that cannot start reading as
/// hand-edited on some future afternoon.
fn edited_row(agent_id: AgentId, updated_at: DateTime<Utc>) -> Agent {
    Agent {
        updated_at,
        ..fake_row(agent_id)
    }
}

/// Plan D55: a row nobody has probed, or one probed longer ago than [`PROBE_TTL`], is stale.
#[test]
fn needs_reprobe_is_absent_or_older_than_the_ttl() {
    let now = Utc::now();
    let agent_id = AgentId::new();
    // Edited a month ago: older than every `probed_at` below, so age is the only thing any of
    // these assertions is measuring.
    let agent = edited_row(agent_id, now - chrono::TimeDelta::days(30));
    assert!(
        needs_reprobe(&agent, None, now),
        "an unprobed box has nothing to go on"
    );
    assert!(
        needs_reprobe(&agent, Some(&probed_row(agent_id, None)), now),
        "a row with no `probed_at` is a row no probe ever wrote"
    );
    assert!(
        needs_reprobe(
            &agent,
            Some(&probed_row(
                agent_id,
                Some(now - chrono::TimeDelta::hours(25))
            )),
            now
        ),
        "25 hours is past the 24-hour window"
    );
    assert!(
        !needs_reprobe(
            &agent,
            Some(&probed_row(
                agent_id,
                Some(now - chrono::TimeDelta::hours(23))
            )),
            now
        ),
        "23 hours is inside it: `agy` self-updates in place, not every hour"
    );
    // A clock that went backwards (an NTP step, a suspended laptop) must not read as stale
    // for the next 24 hours' worth of drift.
    assert!(
        !needs_reprobe(
            &agent,
            Some(&probed_row(
                agent_id,
                Some(now + chrono::TimeDelta::hours(1))
            )),
            now
        ),
        "a future `probed_at` is not stale"
    );
}

/// Blueprint H-9 widened from one chat to the runtime: a re-probe for a
/// `(agent_id, box_id)` excludes every other re-probe for that pair, whichever trigger asked
/// for it, and stops excluding them the moment it is done.
///
/// The unit under test is the claim itself rather than a pair of overlapping chats, and
/// deliberately: `run_reprobe` hard-wires [`SpawnTier2`], so "how many tier-2 handshakes ran"
/// is not observable from the store — both re-probes of an overlap write the same verdict for
/// the same row, which is exactly why the race was benign enough to survive review. What is
/// observable is the exclusion, and the wiring that uses it is one `let`-`else`.
#[test]
fn a_reprobe_claim_excludes_the_same_row_until_it_is_dropped() {
    let claims = ReprobeClaims::default();
    let agent_id = AgentId::new();
    let key = (agent_id, ids::BOX);

    let held = claims.claim(key).expect("nobody is probing this row");
    assert!(
        claims.claim(key).is_none(),
        "a second re-probe for one row is the race H-9 is about"
    );
    assert!(
        claims.claim((AgentId::new(), ids::BOX)).is_some(),
        "another agent on this box is a different row and is not excluded"
    );
    assert!(
        claims.claim((agent_id, BoxId::new())).is_some(),
        "the same agent on another box is a different row too"
    );

    drop(held);
    assert!(
        claims.claim(key).is_some(),
        "the claim is released when the re-probe ends — including when its task is aborted, \
             which is the only way `AgentRuntime::shutdown` ends one"
    );
}

/// The other way to be stale, and the one age alone cannot see: the recording is older than
/// the row it was made from.
///
/// D58 spawns `probe.resolved` whenever its rules pass, so a hand-edited `agent.launch` — new
/// args, a new `HTUI_TOOL_*`, a different binary — would be ignored for up to
/// [`PROBE_TTL`] while every chat kept spawning the recording made from the *old* row. The
/// edit is the event; `agent.updated_at` is where the store records it.
#[test]
fn needs_reprobe_when_the_row_was_edited_after_it_was_probed() {
    let now = Utc::now();
    let agent_id = AgentId::new();
    let probed_at = now - chrono::TimeDelta::hours(2);
    let on_box = probed_row(agent_id, Some(probed_at));

    assert!(
        needs_reprobe(
            &edited_row(agent_id, probed_at + chrono::TimeDelta::minutes(1)),
            Some(&on_box),
            now
        ),
        "a row edited after the probe read it is stale however recently it was probed"
    );
    assert!(
        !needs_reprobe(
            &edited_row(agent_id, probed_at - chrono::TimeDelta::minutes(1)),
            Some(&on_box),
            now
        ),
        "a row the probe read *after* its last edit is what the recording was made from"
    );
    // The probe writes `agent_box`, never `agents`, so a re-probe cannot move `updated_at` and
    // the two stamps meeting exactly is the ordinary steady state, not an edit.
    assert!(
        !needs_reprobe(&edited_row(agent_id, probed_at), Some(&on_box), now),
        "the same instant is not an edit the probe missed"
    );
}

/// Plan D55, the whole shape in one: a stale `acp` row starts its chat **and** gets a tier-2
/// re-probe in the background, and the re-probe's failure never reaches the chat.
#[tokio::test]
async fn a_chat_start_on_a_stale_acp_row_re_probes_in_the_background() {
    let store = MemStore::demo();
    let agent_id = AgentId::new();
    store
        .upsert_agent(&acp_fake_row(agent_id), None)
        .await
        .expect("the acp row lands");
    let backend = Backend::memory(store.clone());
    let mut runtime = AgentRuntime::new(acp_factory(Script::one_turn(vec![ScriptEvent::Emit(
        DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        }),
    )])))
    .with_grace(Duration::from_millis(0));

    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await;
    assert!(
        matches!(served, Served::Start { .. }),
        "the chat starts on what resolution already gave it: {served:?}"
    );
    assert_eq!(
        runtime.background_len(),
        1,
        "an unprobed row is re-probed beside the chat, never in front of it"
    );

    runtime.finish_background(Duration::from_secs(5)).await;
    let on_box = store
        .agents()
        .await
        .expect("the memory store never fails")
        .into_iter()
        .find(|summary| summary.agent.id == agent_id)
        .expect("the row is still there")
        .on_box
        .expect("the re-probe wrote agent_box");
    assert_eq!(
        on_box
            .probe
            .as_ref()
            .and_then(|probe| probe.get("status"))
            .and_then(Value::as_str),
        Some("failed"),
        "`command: unused` spawns nothing: {:?}",
        on_box.probe
    );
    assert!(
        !on_box.enabled,
        "a launch that will not spawn is not enabled"
    );
    assert!(on_box.probed_at.is_some());
}

/// Blueprint D27: while a box probe runs, a chat start on a stale row spawns no staleness
/// re-probe. The box probe ends by probing every agent row on this box, so a second writer
/// of the same `agent_box` row would only race it.
#[tokio::test]
async fn a_chat_start_spawns_no_staleness_reprobe_while_a_box_probe_runs() {
    let store = MemStore::demo();
    let agent_id = AgentId::new();
    store
        .upsert_agent(&acp_fake_row(agent_id), None)
        .await
        .expect("the acp row lands");
    let backend = Backend::memory(store.clone());
    let mut runtime = AgentRuntime::new(acp_factory(Script::one_turn(vec![ScriptEvent::Emit(
        DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        }),
    )])))
    .with_grace(Duration::from_millis(0));
    runtime.box_probe = Some(tokio::spawn(std::future::pending()));
    assert!(runtime.box_probe_running());

    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await;
    assert!(
        matches!(served, Served::Start { .. }),
        "the chat still starts: {served:?}"
    );
    assert_eq!(
        runtime.background_len(),
        0,
        "the box probe re-probes every row anyway"
    );
    runtime.box_probe.take().expect("still held").abort();
}

/// A re-probe mid-chat leaves the latched quota standing, and since MOD-2 plan D74 it is the
/// **store** that guarantees that rather than the probe.
///
/// `probe::agent_box_row` projects `quota: None, quota_at: None` and
/// `WriteStore::upsert_agent_box` writes neither column, so the row the re-probe hands back
/// cannot discard a latch however stale its own copy is. It used to carry both forward, which
/// was the lost update D74 removes. `existing` is still load-bearing for the other reason:
/// `probe_agent` reads its `probe.source` for the manual-entry rule.
///
/// Without this case, a backend that replaced the row wholesale would wipe a box's quota on
/// every stale-row chat start and no test would notice.
#[tokio::test]
async fn a_stale_row_keeps_the_quota_the_probe_does_not_own() {
    let store = MemStore::demo();
    let agent_id = AgentId::new();
    store
        .upsert_agent(&acp_fake_row(agent_id), None)
        .await
        .expect("the acp row lands");
    let quota_at = Utc::now() - chrono::TimeDelta::hours(30);
    let stale = probed_row(agent_id, Some(Utc::now() - chrono::TimeDelta::hours(25)));
    store
        .upsert_agent_box(&stale)
        .await
        .expect("the stale agent_box lands");
    // Through the narrow setter, because since D74 that is the only way the two columns are
    // ever written — an `upsert_agent_box` carrying a `quota` stores `None`.
    store
        .set_agent_box_quota(agent_id, stale.box_id, json!({ "remaining": 1 }), quota_at)
        .await
        .expect("the latch lands on the stale row");
    let backend = Backend::memory(store.clone());
    let mut runtime = AgentRuntime::new(acp_factory(Script::one_turn(vec![ScriptEvent::Emit(
        DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        }),
    )])))
    .with_grace(Duration::from_millis(0));

    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(&backend, &tx, &envelope(9, start(agent_id, "hello")))
        .await;
    assert!(matches!(served, Served::Start { .. }), "{served:?}");
    assert_eq!(runtime.background_len(), 1, "a 25 h old row is stale");
    runtime.finish_background(Duration::from_secs(5)).await;

    let on_box = store
        .agents()
        .await
        .expect("the memory store never fails")
        .into_iter()
        .find(|summary| summary.agent.id == agent_id)
        .expect("the row is still there")
        .on_box
        .expect("the re-probe wrote agent_box");
    assert_eq!(
        on_box.quota,
        Some(json!({ "remaining": 1 })),
        "the upsert cannot write the two columns, so the latched value stands (D74)"
    );
    assert_eq!(on_box.quota_at, Some(quota_at), "and its timestamp with it");
    assert_ne!(
        on_box.probed_at, stale.probed_at,
        "the row was re-probed, so this assertion is over a row the probe actually rewrote"
    );
}

/// The three rows that are **not** re-probed: a `cli` one (no `initialize` to complete), a
/// fresh one, and one whose writer cannot hold the answer.
#[tokio::test]
async fn a_cli_row_and_a_fresh_row_are_not_re_probed() {
    let (store, backend, mut runtime, cli_agent) =
        fixture(Script::one_turn(vec![ScriptEvent::Emit(
            DriverEvent::Done(DoneEvent {
                stop_reason: StopReason::EndTurn,
            }),
        )]))
        .await;
    let (tx, _rx) = mpsc::unbounded_channel();

    let served = runtime
        .serve(&backend, &tx, &envelope(1, start(cli_agent, "hello")))
        .await;
    assert!(matches!(served, Served::Start { .. }), "{served:?}");
    assert_eq!(
        runtime.background_len(),
        0,
        "a `cli` row has no handshake to re-run (plan D55 is tier 2 only)"
    );

    // The same box, an `acp` row, probed a minute ago: inside the TTL. The runtime is a
    // second one because `fixture`'s factory knows only `cli/fake`, and this half has to
    // reach the re-probe decision rather than be refused before it.
    let acp_agent = AgentId::new();
    store
        .upsert_agent(&acp_fake_row(acp_agent), None)
        .await
        .expect("the acp row lands");
    store
        .upsert_agent_box(&probed_row(
            acp_agent,
            Some(Utc::now() - chrono::TimeDelta::minutes(1)),
        ))
        .await
        .expect("the fresh agent_box lands");
    let mut runtime = AgentRuntime::new(acp_factory(Script::one_turn(vec![ScriptEvent::Emit(
        DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        }),
    )])))
    .with_grace(Duration::from_millis(0));
    let served = runtime
        .serve(&backend, &tx, &envelope(2, start(acp_agent, "hello")))
        .await;
    assert!(
        matches!(served, Served::Start { .. }),
        "the chat starts, which is what puts the TTL on the path: {served:?}"
    );
    assert_eq!(
        runtime.background_len(),
        0,
        "a row probed a minute ago is not re-probed"
    );
}

/// An `acp` registry row whose command exists nowhere.
///
/// No `discovery`, so tier 1 has no placeholder to resolve and nothing is searched for: the
/// first thing that can fail is `launch::spawn`'s own lookup, which is [`DriverError::Spawn`]
/// — the one error D60 acts on. Nothing is started anywhere near this test (blueprint H-7).
fn unspawnable_row(id: AgentId) -> Agent {
    Agent {
        name: "unspawnable-acp".to_owned(),
        transport: Transport::Acp,
        launch: json!({ "command": "/nonexistent/htui-d60/agent" }),
        settings: json!({}),
        ..fake_row(id)
    }
}

/// Plan D60: a chat that cannot **spawn** its adapter refreshes this box's row for that agent,
/// in the failed chat's own task.
///
/// The pre-inserted row is deliberately *fresh*, which takes the staleness trigger (D55) off
/// the path and leaves D60 as the only re-probe that can run. `background_len() == 0` with the
/// row untouched **before the task is polled** is `R-NF-3` in the runtime's own terms: the
/// worker's `select!` arm returned having spawned nothing and written nothing.
#[tokio::test]
async fn a_spawn_failure_reports_the_adapters_message_and_reprobes_the_row_off_the_arm() {
    let store = MemStore::demo();
    let agent_id = AgentId::new();
    store
        .upsert_agent(&unspawnable_row(agent_id), None)
        .await
        .expect("the acp row lands");
    let fresh = probed_row(agent_id, Some(Utc::now()));
    store
        .upsert_agent_box(&fresh)
        .await
        .expect("the fresh agent_box lands");
    let backend = Backend::memory(store.clone());
    // The real ACP builder, because the fact under test is what `launch::spawn` does with a
    // command that is not there; a scripted adapter cannot fail to spawn.
    let mut runtime = AgentRuntime::production().with_grace(Duration::from_millis(0));

    let (tx, mut rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await;
    let Served::Start { task, .. } = served else {
        panic!("a chat start opens a session: {served:?}")
    };
    assert_eq!(
        runtime.background_len(),
        0,
        "a fresh row is not stale, so nothing was spawned on the arm"
    );
    let before = stored_box(&store, agent_id).await;
    assert_eq!(
        probe_status(&before),
        Some("ready"),
        "nothing has run yet: {:?}",
        before.probe
    );
    assert_eq!(
        before.probed_at, fresh.probed_at,
        "and the arm wrote nothing"
    );

    task.await;
    drop(tx);
    let mut replies = Vec::new();
    while let Some(reply) = rx.recv().await {
        replies.push(reply);
    }

    let message = replies
        .iter()
        .find_map(|reply| match &reply.reply {
            StoreReply::Failed {
                request: "chat_start",
                message,
            } => Some(message.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the request that asked is answered: {replies:?}"));
    assert!(
        message.contains("is not executable"),
        "the adapter's own message, not a rewrite of it: {message}"
    );
    assert!(
        replies
            .iter()
            .any(|reply| matches!(reply.reply, StoreReply::Chat(ChatFrame::Failed { .. }))),
        "the stream is failed as well as the request: {replies:?}"
    );

    let after = stored_box(&store, agent_id).await;
    assert_eq!(
        probe_status(&after),
        Some("failed"),
        "the spawn failure is a fact about the row: {:?}",
        after.probe
    );
    assert!(
        after
            .probe
            .as_ref()
            .and_then(|probe| probe.pointer("/stderr_tail/0"))
            .and_then(Value::as_str)
            .is_some_and(|line| line.contains("not executable")),
        "the re-probe recorded why: {:?}",
        after.probe
    );
    assert!(
        !after.enabled,
        "a launch that will not spawn is not enabled"
    );
    assert_ne!(
        after.probed_at, before.probed_at,
        "the row was re-probed, not merely rewritten"
    );
}

/// Blueprint H-8: D60 names `Spawn` and nothing else.
///
/// A placeholder that resolves nowhere is [`DriverError::Unresolved`], which the 24-hour
/// staleness path already covers and whose message already names the tool. Re-probing here
/// would spawn an adapter to re-learn what the error just said.
#[tokio::test]
async fn an_unresolved_placeholder_does_not_reprobe() {
    let store = MemStore::demo();
    let agent_id = AgentId::new();
    let mut agent = unspawnable_row(agent_id);
    agent.launch = json!({
        "command": "${gone}",
        "args": [],
        "env": {},
        "discovery": {
            "tools": {
                "gone": { "kind": "path", "names": ["htui-no-such-binary-2f8e"] }
            },
            "handshake": true
        }
    });
    store
        .upsert_agent(&agent, None)
        .await
        .expect("the acp row lands");
    let fresh = probed_row(agent_id, Some(Utc::now()));
    store
        .upsert_agent_box(&fresh)
        .await
        .expect("the fresh agent_box lands");
    let backend = Backend::memory(store.clone());
    let mut runtime = AgentRuntime::production().with_grace(Duration::from_millis(0));

    let (tx, mut rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await;
    let Served::Start { task, .. } = served else {
        panic!("a chat start opens a session: {served:?}")
    };
    task.await;
    drop(tx);
    let mut replies = Vec::new();
    while let Some(reply) = rx.recv().await {
        replies.push(reply);
    }

    let message = replies
        .iter()
        .find_map(|reply| match &reply.reply {
            StoreReply::Failed {
                request: "chat_start",
                message,
            } => Some(message.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the request that asked is answered: {replies:?}"));
    assert!(
        message.contains("gone"),
        "the message names the placeholder: {message}"
    );

    let after = stored_box(&store, agent_id).await;
    assert_eq!(
        probe_status(&after),
        Some("ready"),
        "an `Unresolved` chat start leaves the row alone: {:?}",
        after.probe
    );
    assert_eq!(after.probed_at, fresh.probed_at);
    assert_eq!(runtime.background_len(), 0);
}

/// Blueprint H-9: a stale row and a spawn failure on the same chat are **one** re-probe.
///
/// `ChatArgs.reprobe` is `None` once the staleness path has spawned one, so the two triggers
/// cannot race each other for the same primary key. `MemStore` exposes no write counter, so
/// the count is read off the row itself: `upsert_agent_box` stamps `updated_at` per write, and
/// a second re-probe would necessarily move it.
#[tokio::test]
async fn a_stale_row_reprobes_once_not_twice() {
    let store = MemStore::demo();
    let agent_id = AgentId::new();
    store
        .upsert_agent(&unspawnable_row(agent_id), None)
        .await
        .expect("the acp row lands");
    store
        .upsert_agent_box(&probed_row(
            agent_id,
            Some(Utc::now() - chrono::TimeDelta::hours(25)),
        ))
        .await
        .expect("the stale agent_box lands");
    let backend = Backend::memory(store.clone());
    let mut runtime = AgentRuntime::production().with_grace(Duration::from_millis(0));

    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await;
    let Served::Start { task, .. } = served else {
        panic!("a chat start opens a session: {served:?}")
    };
    assert_eq!(runtime.background_len(), 1, "a 25 h old row is stale");
    runtime.finish_background(Duration::from_secs(5)).await;
    let after_staleness = stored_box(&store, agent_id).await;
    assert_eq!(
        probe_status(&after_staleness),
        Some("failed"),
        "the staleness re-probe is the one that wrote: {:?}",
        after_staleness.probe
    );

    task.await;
    let after_chat = stored_box(&store, agent_id).await;
    assert_eq!(
        after_chat.updated_at, after_staleness.updated_at,
        "the spawn failure found a re-probe already running and started no second one"
    );
    assert_eq!(after_chat.probed_at, after_staleness.probed_at);
}

/// Plan D52: with no writable registry the request is refused **before** anything is spawned.
#[tokio::test]
async fn an_offline_backend_refuses_the_probe_before_spawning_anything() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = htui_store::CacheStore::open(root.path(), "probe-test", 1)
        .await
        .expect("mirror");
    let backend = Backend::Offline {
        cache: cache.clone(),
        since: None,
    };
    let mut runtime = AgentRuntime::new(DriverFactory::new());
    let (tx, _rx) = mpsc::unbounded_channel();

    let served = runtime
        .serve(&backend, &tx, &envelope(1, StoreRequest::ProbeAgents))
        .await;
    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "probe_agents");
            assert!(
                message.contains(htui_store::REGISTRY_ON_SERVER_ONLY),
                "the offline backend's own sentence, not a second one: {message}"
            );
        }
        other => panic!("an offline backend refuses the probe: {other:?}"),
    }
    assert_eq!(
        runtime.background_len(),
        0,
        "probing costs process spawns; a probe with nowhere to write is refused before any"
    );
    cache.close().await;

    // The other refusal, for the same reason: a box that is not registered has no `agent_box`
    // primary key to write against.
    let backend = Backend::memory(MemStore::new());
    let served = runtime
        .serve(&backend, &tx, &envelope(2, StoreRequest::ProbeAgents))
        .await;
    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "probe_agents");
            assert!(message.contains("not registered"), "{message}");
        }
        other => panic!("an unregistered box refuses the probe: {other:?}"),
    }
    assert_eq!(runtime.background_len(), 0);
}

/// Plan D53: the task the runtime owns answers the request itself, exactly once, at the
/// request's own address, and with the reply the Settings section already renders.
#[tokio::test]
async fn the_probe_task_answers_once_at_the_requests_address_with_agents() {
    let store = unresolvable_registry().await;
    let backend = Backend::memory(store.clone());
    let mut runtime = AgentRuntime::new(DriverFactory::new());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let request = RequestEnvelope {
        seq: 7,
        origin: Origin::Tab(crate::ui::tabs::TabId("settings")),
        request: StoreRequest::ProbeAgents,
    };

    let served = runtime.serve(&backend, &tx, &request).await;
    assert!(
        matches!(served, Served::Deferred),
        "the probe is deferred to the runtime's own task: {served:?}"
    );
    assert_eq!(runtime.background_len(), 1);

    runtime.finish_background(Duration::from_secs(5)).await;
    drop(tx);
    let mut replies = Vec::new();
    while let Some(reply) = rx.recv().await {
        replies.push(reply);
    }

    assert_eq!(replies.len(), 1, "exactly one reply: {replies:?}");
    assert_eq!(replies[0].seq, 7);
    assert!(
        matches!(&replies[0].origin, Origin::Tab(id) if id.0 == "settings"),
        "{:?}",
        replies[0].origin
    );
    let StoreReply::Agents(rows) = &replies[0].reply else {
        panic!(
            "the probe answers with the registry: {:?}",
            replies[0].reply
        )
    };
    // Three since MOD-2 D79 added the `cli` row: the demo fixture derives from `seed_rows`,
    // so a registry addition lands here without this test being about the registry.
    assert_eq!(rows.len(), 3);
    for row in rows {
        let on_box = row
            .on_box
            .as_ref()
            .expect("every enabled row was probed and written");
        assert_eq!(
            on_box
                .probe
                .as_ref()
                .and_then(|probe| probe.get("status"))
                .and_then(Value::as_str),
            Some("missing"),
            "a tool that resolves nowhere is `missing`: {:?}",
            on_box.probe
        );
        assert!(
            !on_box.enabled,
            "a missing agent is not enabled on this box"
        );
    }

    let stored = store.agents().await.expect("the memory store never fails");
    assert_eq!(
        stored
            .iter()
            .filter(|summary| summary.on_box.is_some())
            .count(),
        3,
        "the reply states what the task itself wrote"
    );
}

/// MOD-23 D243: a row the human switched off on this box stays off in the probe's own reply,
/// as the store keeps it (`enabled AND NOT user_off`), though the probe finds it `ready`. The
/// row is a `cli` row whose `launch` is a literal command with no `discovery`, so it probes
/// `ready` and nothing is spawned: a `cli` row has no handshake. (Blueprint F-10 said `acp`,
/// but an `acp` row with no `discovery` does run tier 2: `probe.rs`'s `is_none_or`.) The box
/// probe shares `probe_agents_on`, so this covers its reply too.
#[tokio::test]
async fn a_probe_reply_keeps_a_switched_off_row_off() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let command = tmp.path().join("agent-bin");
    std::fs::write(&command, "").expect("the literal command exists");
    let store = MemStore::demo();
    let now = Utc::now();
    let agent = Agent {
        id: AgentId::new(),
        name: "agent-literal".to_owned(),
        transport: Transport::Cli,
        launch: json!({ "command": command.to_string_lossy(), "args": [], "env": {} }),
        models: Vec::new(),
        default_model: None,
        billing: htui_core::model::Billing::Subscription,
        enabled: true,
        settings: json!({}),
        created_at: now,
        updated_at: now,
    };
    store
        .upsert_agent(&agent, None)
        .await
        .expect("the new row lands");
    store
        .set_agent_box_enabled(agent.id, ids::BOX, false)
        .await
        .expect("the switch lands");
    let rows: Vec<_> = store
        .agents()
        .await
        .expect("the memory store never fails")
        .into_iter()
        .filter(|summary| summary.agent.id == agent.id)
        .collect();
    assert!(rows[0].user_off, "the read carries the switch");

    let replied = probe_agents_on(
        &Writer::Memory(store.clone()),
        ids::BOX,
        rows,
        &ProbeEnv::host(tmp.path().to_path_buf()).without_versions(),
    )
    .await
    .expect("the memory store never fails");

    let on_box = replied[0].on_box.as_ref().expect("the probe wrote a row");
    assert_eq!(
        on_box
            .probe
            .as_ref()
            .and_then(|probe| probe.get("status"))
            .and_then(Value::as_str),
        Some("ready"),
        "a literal command resolves without a spawn"
    );
    assert!(
        !on_box.enabled,
        "the reply says what the store kept: a switched-off row stays off"
    );
    let stored = store
        .agents()
        .await
        .expect("the memory store never fails")
        .into_iter()
        .find(|summary| summary.agent.id == agent.id)
        .expect("the row is still listed");
    assert!(stored.user_off);
    assert!(
        !stored.on_box.expect("the probe's row").enabled,
        "the store kept the veto"
    );
}
