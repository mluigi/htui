//! The `replies` topic of `tests`.
#![cfg(test)]

use super::*;

/// Plan D155: the five trait reads are the inherent reads of the same name.
#[tokio::test]
async fn backend_graphs_delegates_each_read() {
    let (store, agent) = seeded_store().await;
    let backend = Backend::memory(store);
    let graphs = HostGraphs(backend.clone());

    let resolved = GraphSource::resolve_graph(&graphs, ids::HTUI_ANA_2)
        .await
        .expect("the read answers");
    assert_eq!(
        resolved,
        backend
            .resolve_graph(ids::HTUI_ANA_2)
            .await
            .expect("the read answers")
    );
    let resolved = resolved.expect("the demo item has a graph");
    let phase = resolved.phases.first().expect("the graph has a phase");

    assert_eq!(
        GraphSource::phase_agents(&graphs, phase.phase.id)
            .await
            .expect("the read answers"),
        backend
            .phase_agents(phase.phase.id)
            .await
            .expect("the read answers")
    );
    assert_eq!(
        GraphSource::prompt_template(&graphs, ids::PROJECT_HTUI, &phase.phase.name, None)
            .await
            .expect("the read answers"),
        backend
            .prompt_template(ids::PROJECT_HTUI, &phase.phase.name, None)
            .await
            .expect("the read answers")
    );
    let row = GraphSource::agent(&graphs, agent)
        .await
        .expect("the read answers")
        .expect("the scripted row is registered");
    assert_eq!(row.name, "scripted");
    assert_eq!(
        GraphSource::agent(&graphs, AgentId::new())
            .await
            .expect("the read answers"),
        None,
        "an unknown id is no row"
    );
    let boxes = GraphSource::agent_boxes(&graphs, ids::BOX)
        .await
        .expect("the read answers");
    assert_eq!(
        boxes,
        backend
            .agent_boxes(ids::BOX)
            .await
            .expect("the read answers")
    );
    assert!(boxes.iter().any(|row| row.agent_id == agent));
}

/// Blueprint D209, §12: twelve distinct names, each the `name()` of its request, none shared
/// with another `StoreRequest`. MOD-132 M2 P10 appended `collect`, so no earlier index moved.
#[test]
fn orch_names_are_twelve_distinct_request_names() {
    let requests = every_orch_request();
    assert_eq!(requests.len(), ORCH_NAMES.len());
    for (request, name) in requests.into_iter().zip(ORCH_NAMES) {
        assert_eq!(StoreRequest::Orch(request).name(), name);
    }
    let distinct: BTreeSet<&str> = ORCH_NAMES.into_iter().collect();
    assert_eq!(distinct.len(), 12);
    assert_eq!(ORCH_NAMES[5], "promote_step", "read by index in `htui`");
    assert_eq!(ORCH_NAMES[11], "collect");
    for other in [
        StoreRequest::RunStream {
            item: ids::HTUI_ANA_2,
        },
        StoreRequest::Document(DocumentId::new()),
        StoreRequest::RunActions(ids::HTUI_ANA_2),
        StoreRequest::Runs(ids::HTUI_ANA_2),
    ] {
        assert!(!distinct.contains(other.name()), "{}", other.name());
    }
}

/// MOD-41 plan D7: a [`RunRequest`] is named exactly as the `StoreRequest` it was cut from, so
/// a `Failed` reply's `request` still matches the Runs pane's and the Chat tab's lists.
#[test]
fn run_request_names_match_store_request_names() {
    let item = ids::HTUI_ANA_2;
    let mut pairs: Vec<(RunRequest, StoreRequest)> = every_orch_request()
        .into_iter()
        .map(|request| {
            (
                RunRequest::Orch(request.clone()),
                StoreRequest::Orch(request),
            )
        })
        .collect();
    pairs.push((
        RunRequest::Stream { item },
        StoreRequest::RunStream { item },
    ));
    pairs.push((RunRequest::Actions(item), StoreRequest::RunActions(item)));
    assert_eq!(pairs.len(), ORCH_NAMES.len() + 2);
    for (run, store) in pairs {
        assert_eq!(run.name(), store.name(), "{run:?}");
    }
}

/// MOD-41 plan D7: each [`RunReply`] reaches the loop as its one `StoreReply`, at the
/// address's own `seq` and origin.
#[test]
fn tui_replies_map_every_run_reply() {
    let (replies, mut answers) = mpsc::unbounded_channel();
    let sink = TuiReplies(replies);
    let to = crate::agent_worker::ReplyAddr {
        seq: 7,
        origin: Origin::App,
    };
    let (item, run) = (ids::HTUI_ANA_2, RunId::new());
    for reply in [
        RunReply::Orch(OrchReply::CleanedUp { run }),
        RunReply::Frame(super::super::RunFrame::subscribed(item)),
        RunReply::Actions(Box::new(testing::unreachable_actions(item, String::new()))),
        RunReply::Failed {
            request: "run_actions",
            message: "gone".to_owned(),
        },
    ] {
        sink.send(&to, reply);
    }

    let mut got = Vec::new();
    while let Ok(envelope) = answers.try_recv() {
        assert_eq!((envelope.seq, &envelope.origin), (7, &Origin::App));
        got.push(envelope.reply);
    }
    assert_eq!(got.len(), 4, "one reply per send: {got:?}");
    assert!(
        matches!(&got[0], StoreReply::Orch(OrchReply::CleanedUp { run: of }) if *of == run),
        "{:?}",
        got[0]
    );
    assert!(
        matches!(&got[1], StoreReply::RunStream(super::super::RunFrame { item: of, run: None, kind: FrameKind::Subscribed })
            if *of == item),
        "{:?}",
        got[1]
    );
    assert!(
        matches!(&got[2], StoreReply::RunActions(actions) if actions.item == item),
        "{:?}",
        got[2]
    );
    assert!(
        matches!(&got[3], StoreReply::Failed { request: "run_actions", message } if message == "gone"),
        "{:?}",
        got[3]
    );
}

/// MOD-41 blueprint F-6 (plan D5's P-4): the runtime instantiates for the TUI's
/// `(Backend, TuiReplies)` and the headless `(PgStore, Unaddressed)`, through both of its
/// entry points: `sweep_with` (the sweep, `resumed`, `reclaim`, the retried claims) and
/// `serve_request` (the verdicts and, through `spawn_task`, every command). That each spawned
/// future is `Send` needs no test: the generic bodies of `sweep_with`, `serve_request` and
/// `spawn_supervised` already prove it for any `H: WorkerHost` and `P: ReplySink`, or the
/// library does not compile.
#[test]
fn a_generic_runtime_future_spawns() {
    fn generic<H: htui_core::store::WorkerHost, P: ReplySink>(
        runtime: &mut htui_worker::RunRuntime<H, P>,
        host: &H,
        sink: &P,
        addr: P::Addr,
        request: RunRequest,
    ) {
        runtime.sweep_with(host, sink);
        drop(runtime.serve_request(host, sink, addr, request, &LiveChats::default()));
    }
    let _ = generic::<Backend, TuiReplies>;
    let _ = generic::<PgStore, htui_worker::Unaddressed>;
}

/// Blueprint D183: with no runtime, the stream is acknowledged, the verdicts are read and the
/// document is served; only a command is refused, by name.
#[tokio::test]
async fn a_try_serve_without_a_runtime_answers_the_stream_and_the_actions() {
    let backend = Backend::memory(MemStore::demo());

    let StoreReply::RunStream(frame) = store_worker::serve(
        &backend,
        &StoreRequest::RunStream {
            item: ids::HTUI_ANA_2,
        },
    )
    .await
    else {
        panic!("a subscription is acknowledged");
    };
    assert_eq!(frame.item, ids::HTUI_ANA_2);
    assert!(matches!(frame.kind, FrameKind::Subscribed));

    let StoreReply::RunActions(actions) =
        store_worker::serve(&backend, &StoreRequest::RunActions(ids::HTUI_ANA_2)).await
    else {
        panic!("the verdicts are read");
    };
    assert_eq!(actions.item, ids::HTUI_ANA_2);
    assert_eq!(actions.run, Ok(()), "an open item may start a run");

    let heads = backend
        .documents(ids::HTUI_FEAT_1)
        .await
        .expect("the demo documents");
    let head = heads.first().expect("the demo item has a document");
    let StoreReply::Document(document) =
        store_worker::serve(&backend, &StoreRequest::Document(head.id)).await
    else {
        panic!("the document is read");
    };
    assert_eq!(document.expect("the row exists").id, head.id);

    for request in every_orch_request() {
        let name = request.name();
        let reply = store_worker::serve(&backend, &StoreRequest::Orch(request)).await;
        assert!(
            matches!(&reply, StoreReply::Failed { request, message }
                if *request == name && message == store_worker::NO_RUN_RUNTIME),
            "{reply:?}"
        );
    }
}
