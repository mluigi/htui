//! The bundle readiness read: its rows, its cache and TTL, and the requests joining a read.

use super::*;
use crate::agent_worker::write_executable::write_executable;
use htui_core::model::bundle::{BundlePartKind, bundled};
use htui_core::model::{EntryStatus, Readiness};

/// What the fake gortex answers as its daemon status.
const READY_STATUS: &str = r#"{"ready":true,"version":"v0.64.11+c7abb9b9","warmup_seconds":186}"#;

/// What a fake gortex answers on its second and later daemon runs when a case wants the
/// two runs told apart: still loading, so the entry reads `warming`.
const WARMING_STATUS: &str =
    r#"{"ready":false,"version":"v0.64.11+c7abb9b9","warmup_seconds":186}"#;

/// The bundled gortex entry's binary (its spec key), the arguments the spec asks it for a
/// version with, and the arguments of its one daemon read.
fn gortex_argv() -> (String, String, String) {
    let entry = &bundled().entries["gortex"];
    let tool = entry
        .parts
        .iter()
        .find_map(|part| match &part.kind {
            BundlePartKind::Binary { probe } if part.key == entry.ready.binary => {
                Some(probe.clone())
            }
            _ => None,
        })
        .expect("the entry's ready.binary names a binary part");
    let version = match &box_probe::spec::seed().tools[&tool] {
        htui_agent::launch::ToolProbe::Path {
            version: Some(version),
            ..
        } => version.args.join(" "),
        other => panic!("{tool} has no version probe: {other:?}"),
    };
    let daemon = entry
        .ready
        .daemon
        .as_ref()
        .expect("the entry has a daemon probe")
        .args
        .join(" ");
    (tool, version, daemon)
}

/// A box under a temporary directory, with a fake gortex on its `PATH`.
struct Rig {
    tmp: tempfile::TempDir,
    tool: String,
    version: String,
    daemon: String,
}

impl Rig {
    /// A box whose daemon read is answered at once.
    fn open() -> Self {
        let rig = Self::gated();
        rig.open_gate();
        rig
    }

    /// A box whose daemon read waits until [`open_gate`](Self::open_gate): a read that is
    /// provably still in flight while a case serves its next request.
    ///
    /// The catalogue's `deadline_ms` (5 s) bounds that wait, so a case opens the gate
    /// before it awaits anything slow; no assertion may depend on the deadline.
    fn gated() -> Self {
        Self::build(None)
    }

    /// [`gated`](Self::gated), and every daemon run after the first answers `later`: the
    /// answer of a run says which run it was.
    fn gated_then(later: &str) -> Self {
        Self::build(Some(later))
    }

    fn build(later: Option<&str>) -> Self {
        let (tool, version, daemon) = gortex_argv();
        let rig = Self {
            tmp: tempfile::tempdir().expect("a temporary box"),
            tool,
            version,
            daemon,
        };
        // Shell builtins only: the box's `PATH` is its `bin` alone.
        let later = later.map_or_else(String::new, |later| {
            format!(
                "if [ -e '{ran}' ]; then echo '{later}'; exit 0; fi; : > '{ran}'; ",
                ran = rig.tmp.path().join("ran").display()
            )
        });
        let text = format!(
            "#!/bin/sh\necho \"{tool} $*\" >> '{log}'\ncase \"$*\" in\n  \
                     '{version}') echo 'gortex v0.64.11+c7abb9b9' ;;\n  \
                     '{daemon}') {later}while [ ! -e '{gate}' ]; do sleep 0.02; done; \
                     echo '{status}' ;;\n  \
                     *) : > '{started}'; exit 64 ;;\nesac\n",
            tool = rig.tool,
            log = rig.log().display(),
            version = rig.version,
            daemon = rig.daemon,
            gate = rig.gate().display(),
            status = READY_STATUS,
            started = rig.sentinel().display(),
        );
        write_executable(&rig.tmp.path().join("bin").join(&rig.tool), &text);
        rig
    }

    fn log(&self) -> std::path::PathBuf {
        self.tmp.path().join("argv.log")
    }

    fn gate(&self) -> std::path::PathBuf {
        self.tmp.path().join("gate")
    }

    fn sentinel(&self) -> std::path::PathBuf {
        self.tmp.path().join("STARTED")
    }

    fn open_gate(&self) {
        std::fs::write(self.gate(), "").expect("open the gate");
    }

    /// What the fake recorded, one `<tool> <argv>` per run.
    fn argv(&self) -> Vec<String> {
        std::fs::read_to_string(self.log())
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    /// How many times the catalogue's daemon read ran.
    fn daemon_runs(&self) -> usize {
        let line = format!("{} {}", self.tool, self.daemon);
        self.argv().iter().filter(|run| **run == line).count()
    }

    /// Plan D4: the sentinel is absent and every run was the spec's version probe or the
    /// catalogue's daemon read, nothing else.
    fn assert_nothing_started(&self) {
        assert!(
            !self.sentinel().exists(),
            "a fake ran an argv nobody declared: {:?}",
            self.argv()
        );
        let allowed = [
            format!("{} {}", self.tool, self.version),
            format!("{} {}", self.tool, self.daemon),
        ];
        for run in self.argv() {
            assert!(allowed.contains(&run), "an undeclared run: {run:?}");
        }
    }

    /// A runtime over this box, with no installer and fixed hardware.
    fn runtime(&self) -> AgentRuntime {
        self.runtime_with(fake_hardware())
    }

    fn runtime_with(&self, hardware: Arc<dyn HardwareSource>) -> AgentRuntime {
        AgentRuntime::new(DriverFactory::new()).with_probe_env(fake_env(self.tmp.path()), hardware)
    }
}

fn demo_backend() -> Backend {
    Backend::memory(MemStore::demo())
}

/// Serves a `BundleReadiness` at `seq`.
async fn ready_at(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
    seq: Seq,
    refresh: bool,
) -> Served {
    runtime
        .serve(
            backend,
            tx,
            &envelope(seq, StoreRequest::BundleReadiness { refresh }),
        )
        .await
}

/// The rows of the next reply, which must answer `seq` with `BundleReadiness`.
async fn ready_reply(
    rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>,
    seq: Seq,
) -> Vec<EntryStatus> {
    let reply = next_reply(rx, Duration::from_secs(30)).await;
    assert_eq!(reply.seq, seq, "the read answers its own request");
    match reply.reply {
        StoreReply::BundleReadiness(rows) => rows,
        other => panic!("a readiness read answers with rows: {other:?}"),
    }
}

/// The rows of an answer served at once, from the cache.
fn ready_cached(served: Served) -> Vec<EntryStatus> {
    match served {
        Served::Reply(StoreReply::BundleReadiness(rows)) => rows,
        other => panic!("a fresh cache answers at once: {other:?}"),
    }
}

/// The rows the fake box reads as: one per catalogue entry, the fake gortex ready and
/// every other tool absent.
fn assert_rig_rows(rows: &[EntryStatus]) {
    assert_rig_rows_as(rows, &Readiness::Ready);
}

/// [`assert_rig_rows`] with the fake gortex reading as `gortex`.
fn assert_rig_rows_as(rows: &[EntryStatus], gortex: &Readiness) {
    let keys: Vec<&str> = rows.iter().map(|row| row.key.as_str()).collect();
    let want: Vec<&str> = bundled().entries.keys().map(String::as_str).collect();
    assert_eq!(keys, want, "one row per catalogue entry, in key order");
    for row in rows {
        let want = if row.key == "gortex" {
            gortex
        } else {
            &Readiness::NotInstalled
        };
        assert_eq!(&row.readiness, want, "{row:?}");
    }
}

/// The first read probes: one daemon run, every entry a row, one answer at its own
/// address, and nothing started.
#[tokio::test]
async fn a_first_read_probes_and_answers_once() {
    let rig = Rig::open();
    let backend = demo_backend();
    let mut runtime = rig.runtime();
    let (tx, mut rx) = mpsc::unbounded_channel();

    let served = ready_at(&mut runtime, &backend, &tx, 1, false).await;
    assert!(
        matches!(served, Served::Deferred),
        "a cold read answers from its own task: {served:?}"
    );
    assert_rig_rows(&ready_reply(&mut rx, 1).await);
    runtime.finish_background(Duration::from_secs(5)).await;

    assert_eq!(rig.daemon_runs(), 1, "{:?}", rig.argv());
    rig.assert_nothing_started();
    assert!(rx.try_recv().is_err(), "a read answers exactly once");
}

/// Plan D1: the rows follow the catalogue's key order, whatever order the entries finish
/// reading in.
#[tokio::test]
async fn the_rows_follow_the_catalogue_key_order() {
    let rig = Rig::open();
    let backend = demo_backend();
    let mut runtime = rig.runtime();
    let (tx, mut rx) = mpsc::unbounded_channel();

    ready_at(&mut runtime, &backend, &tx, 1, false).await;
    let rows = ready_reply(&mut rx, 1).await;
    let keys: Vec<&str> = rows.iter().map(|row| row.key.as_str()).collect();
    let want: Vec<&str> = bundled().entries.keys().map(String::as_str).collect();
    assert_eq!(keys, want);
    assert!(
        keys.is_sorted(),
        "the catalogue's key order is sorted: {keys:?}"
    );
    runtime.finish_background(Duration::from_secs(5)).await;
}

/// Plan D5: inside `READY_TTL` the cache answers at once and nothing runs.
#[tokio::test]
async fn a_second_read_inside_the_ttl_is_the_cache_and_runs_nothing() {
    let rig = Rig::open();
    let backend = demo_backend();
    let mut runtime = rig.runtime();
    let (tx, mut rx) = mpsc::unbounded_channel();

    ready_at(&mut runtime, &backend, &tx, 1, false).await;
    let first = ready_reply(&mut rx, 1).await;
    runtime.finish_background(Duration::from_secs(5)).await;
    let runs = rig.argv().len();

    let second = ready_cached(ready_at(&mut runtime, &backend, &tx, 2, false).await);

    assert_eq!(second, first, "the cache hands back what the read stored");
    assert_eq!(rig.daemon_runs(), 1, "no second run inside the TTL");
    assert_eq!(rig.argv().len(), runs, "no child of any kind was spawned");
    assert_eq!(runtime.background_len(), 0, "and no task");
    rig.assert_nothing_started();
}

/// Plan D5: `refresh` reads again although the cache is fresh.
#[tokio::test]
async fn a_refresh_reads_again() {
    let rig = Rig::open();
    let backend = demo_backend();
    let mut runtime = rig.runtime();
    let (tx, mut rx) = mpsc::unbounded_channel();

    ready_at(&mut runtime, &backend, &tx, 1, false).await;
    ready_reply(&mut rx, 1).await;
    runtime.finish_background(Duration::from_secs(5)).await;

    let served = ready_at(&mut runtime, &backend, &tx, 2, true).await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    assert_rig_rows(&ready_reply(&mut rx, 2).await);
    runtime.finish_background(Duration::from_secs(5)).await;

    assert_eq!(rig.daemon_runs(), 2, "the refresh ran the read again");
    rig.assert_nothing_started();
    assert!(rx.try_recv().is_err(), "each request is answered once");
}

/// Plan D5: a cache older than `READY_TTL` is read again without a `refresh`.
#[tokio::test]
async fn a_read_past_the_ttl_reads_again() {
    let rig = Rig::open();
    let backend = demo_backend();
    let mut runtime = rig.runtime();
    let (tx, mut rx) = mpsc::unbounded_channel();

    ready_at(&mut runtime, &backend, &tx, 1, false).await;
    ready_reply(&mut rx, 1).await;
    runtime.finish_background(Duration::from_secs(5)).await;

    // Just inside the TTL the cache still answers; one second past it, it does not.
    runtime.backdate_bundle_ready(
        chrono::Duration::from_std(READY_TTL).expect("a small duration")
            - chrono::Duration::seconds(5),
    );
    ready_cached(ready_at(&mut runtime, &backend, &tx, 2, false).await);
    assert_eq!(rig.daemon_runs(), 1);

    runtime.backdate_bundle_ready(chrono::Duration::seconds(10));
    let served = ready_at(&mut runtime, &backend, &tx, 3, false).await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    assert_rig_rows(&ready_reply(&mut rx, 3).await);
    runtime.finish_background(Duration::from_secs(5)).await;
    assert_eq!(rig.daemon_runs(), 2);
    rig.assert_nothing_started();
}

/// A second request on a cold cache, while the first one's read is in flight, joins that
/// read: one daemon run, each request answered once at its own address.
#[tokio::test]
async fn a_second_request_joins_the_read_in_flight() {
    let rig = Rig::gated();
    let backend = demo_backend();
    let mut runtime = rig.runtime();
    let (tx, mut rx) = mpsc::unbounded_channel();

    let first = ready_at(&mut runtime, &backend, &tx, 1, false).await;
    let second = ready_at(&mut runtime, &backend, &tx, 2, false).await;
    assert!(matches!(first, Served::Deferred), "{first:?}");
    assert!(
        matches!(second, Served::Deferred),
        "a joined request waits for the read: {second:?}"
    );
    assert_eq!(
        runtime.background_len(),
        1,
        "the joined request spawned nothing"
    );
    assert!(rx.try_recv().is_err(), "the gate holds the read");

    rig.open_gate();
    let mut seqs = Vec::new();
    for _ in 0..2 {
        let reply = next_reply(&mut rx, Duration::from_secs(30)).await;
        match &reply.reply {
            StoreReply::BundleReadiness(rows) => assert_rig_rows(rows),
            other => panic!("a joined read answers with rows: {other:?}"),
        }
        seqs.push(reply.seq);
    }
    seqs.sort_unstable();
    assert_eq!(seqs, vec![1, 2]);
    runtime.finish_background(Duration::from_secs(5)).await;
    assert_eq!(rig.daemon_runs(), 1, "one run serves both requests");
    rig.assert_nothing_started();
    assert!(rx.try_recv().is_err(), "each request is answered once");
}

/// MOD-128 M2 F2: a `refresh` that finds a read in flight is not answered by it, for that
/// read may have started before what the refresh is about (an install that finished
/// since). A second read starts when the first lands, and the refresh is answered from it;
/// the request the first read had joined keeps the first read's rows.
#[tokio::test]
async fn a_refresh_during_a_read_is_answered_by_a_second_read() {
    let rig = Rig::gated_then(WARMING_STATUS);
    let backend = demo_backend();
    let mut runtime = rig.runtime();
    let (tx, mut rx) = mpsc::unbounded_channel();

    ready_at(&mut runtime, &backend, &tx, 1, false).await;
    let refreshed = ready_at(&mut runtime, &backend, &tx, 2, true).await;
    assert!(matches!(refreshed, Served::Deferred), "{refreshed:?}");
    assert_eq!(runtime.background_len(), 1, "the refresh spawned nothing");
    assert!(rx.try_recv().is_err(), "the gate holds the read");

    rig.open_gate();
    let first = ready_reply(&mut rx, 1).await;
    assert_rig_rows_as(&first, &Readiness::Ready);
    let second = ready_reply(&mut rx, 2).await;
    assert_rig_rows_as(&second, &Readiness::Warming);
    runtime.finish_background(Duration::from_secs(5)).await;
    assert_eq!(rig.daemon_runs(), 2, "the refresh got a read of its own");
    rig.assert_nothing_started();
    assert!(rx.try_recv().is_err(), "each request is answered once");

    // What is cached is the second read, the one that started last.
    let cached = ready_cached(ready_at(&mut runtime, &backend, &tx, 3, false).await);
    assert_eq!(cached, second);
    assert_eq!(rig.daemon_runs(), 2, "and it is a cache hit");
}

/// Two refreshes during one read share the one second read, and the request the read
/// started for keeps the first one's rows.
#[tokio::test]
async fn two_refreshes_during_one_read_share_the_second_read() {
    let rig = Rig::gated_then(WARMING_STATUS);
    let backend = demo_backend();
    let mut runtime = rig.runtime();
    let (tx, mut rx) = mpsc::unbounded_channel();

    ready_at(&mut runtime, &backend, &tx, 1, false).await;
    ready_at(&mut runtime, &backend, &tx, 2, true).await;
    ready_at(&mut runtime, &backend, &tx, 3, true).await;
    assert_eq!(runtime.background_len(), 1, "no refresh spawned a task");

    rig.open_gate();
    assert_rig_rows_as(&ready_reply(&mut rx, 1).await, &Readiness::Ready);
    let mut seqs = Vec::new();
    for _ in 0..2 {
        let reply = next_reply(&mut rx, Duration::from_secs(30)).await;
        match &reply.reply {
            StoreReply::BundleReadiness(rows) => {
                assert_rig_rows_as(rows, &Readiness::Warming);
            }
            other => panic!("a refresh is answered with rows: {other:?}"),
        }
        seqs.push(reply.seq);
    }
    seqs.sort_unstable();
    assert_eq!(seqs, vec![2, 3]);
    runtime.finish_background(Duration::from_secs(5)).await;
    assert_eq!(
        rig.daemon_runs(),
        2,
        "one second read serves both refreshes"
    );
    rig.assert_nothing_started();
    assert!(rx.try_recv().is_err(), "each request is answered once");
}

/// A plain request that joins a read does not make another: not one the refresh started,
/// and not one a refresh found in flight (nothing is owed a second read then).
#[tokio::test]
async fn a_plain_request_joining_a_read_runs_nothing_more() {
    let rig = Rig::gated_then(WARMING_STATUS);
    let backend = demo_backend();
    let mut runtime = rig.runtime();
    let (tx, mut rx) = mpsc::unbounded_channel();

    // The read is a refresh's own: it started after the refresh asked.
    ready_at(&mut runtime, &backend, &tx, 1, true).await;
    ready_at(&mut runtime, &backend, &tx, 2, false).await;
    assert_eq!(runtime.background_len(), 1);

    rig.open_gate();
    let mut seqs = Vec::new();
    for _ in 0..2 {
        let reply = next_reply(&mut rx, Duration::from_secs(30)).await;
        match &reply.reply {
            StoreReply::BundleReadiness(rows) => {
                assert_rig_rows_as(rows, &Readiness::Ready);
            }
            other => panic!("a joined read answers with rows: {other:?}"),
        }
        seqs.push(reply.seq);
    }
    seqs.sort_unstable();
    assert_eq!(seqs, vec![1, 2]);
    runtime.finish_background(Duration::from_secs(5)).await;
    assert_eq!(
        rig.daemon_runs(),
        1,
        "one read serves a refresh and a plain request"
    );
    rig.assert_nothing_started();
    assert!(rx.try_recv().is_err(), "each request is answered once");
}

/// Plan D5: a status read holds no install claim, and a claim held does not refuse it:
/// a read in flight does not refuse a box probe, and a box probe holding its claim does
/// not refuse a read.
#[tokio::test]
async fn the_read_takes_no_install_claim() {
    let backend = demo_backend();

    // A read in flight: no claim is held, and a box probe starts beside it.
    let rig = Rig::gated();
    let mut runtime = rig.runtime();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let served = ready_at(&mut runtime, &backend, &tx, 1, false).await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    assert!(!runtime.install_running(), "a readiness read is no install");
    assert_eq!(runtime.background_len(), 1);
    assert_eq!(
        runtime.writing_background_len(),
        0,
        "the read writes no `agent_box`"
    );
    assert!(runtime.claim_is_free().is_ok(), "and holds no claim");
    let probed = runtime
        .serve(&backend, &tx, &envelope(2, StoreRequest::ProbeBox))
        .await;
    assert!(
        matches!(probed, Served::Deferred),
        "a read in flight does not refuse a box probe: {probed:?}"
    );
    // Both the probe's acceptance and the read's being in flight are shown above. The gate
    // opens before anything awaited here can take long, so no assertion below depends on
    // the catalogue's 5 s deadline for the daemon read (a probe under load may).
    assert!(rx.try_recv().is_err(), "the gated read has not answered");
    rig.open_gate();
    let mut answers = BTreeMap::new();
    for _ in 0..2 {
        let reply = next_reply(&mut rx, Duration::from_secs(30)).await;
        answers.insert(reply.seq, reply.reply);
    }
    match answers.remove(&2) {
        Some(StoreReply::BoxProbed(..)) => {}
        other => panic!("the box probe answers beside the read: {other:?}"),
    }
    match answers.remove(&1) {
        Some(StoreReply::BundleReadiness(rows)) => assert_rig_rows(&rows),
        other => panic!("the read answers beside the box probe: {other:?}"),
    }
    runtime.finish_background(Duration::from_secs(5)).await;

    // A box probe holding its claim: the read is served all the same.
    let rig = Rig::open();
    let gate = Arc::new(tokio::sync::Notify::new());
    let mut runtime = rig.runtime_with(Arc::new(GatedHardware {
        gate: Arc::clone(&gate),
    }));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let probed = runtime
        .serve(&backend, &tx, &envelope(3, StoreRequest::ProbeBox))
        .await;
    assert!(matches!(probed, Served::Deferred), "{probed:?}");
    assert!(runtime.box_probe_running());
    assert!(
        runtime.claim_is_free().is_err(),
        "the probe holds the claim"
    );
    let served = ready_at(&mut runtime, &backend, &tx, 4, false).await;
    assert!(
        matches!(served, Served::Deferred),
        "a held claim does not refuse a read: {served:?}"
    );
    assert_rig_rows(&ready_reply(&mut rx, 4).await);
    gate.notify_one();
    runtime.finish_background(Duration::from_secs(10)).await;
    rig.assert_nothing_started();
}

/// The state a plain request is asked against, with the address of request `seq`.
fn ask(state: &ReadyShared, tx: &mpsc::UnboundedSender<ReplyEnvelope>, seq: Seq) -> ReadyAsk {
    ask_as(state, tx, seq, false)
}

/// [`ask`] for a request that says whether it is a `refresh`.
fn ask_as(
    state: &ReadyShared,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
    seq: Seq,
    refresh: bool,
) -> ReadyAsk {
    ask_bundle_readiness(
        state,
        tx,
        ReplyAddr {
            seq,
            origin: Origin::Tab(crate::ui::tabs::TabId("skills")),
        },
        refresh,
        Utc::now(),
    )
}

/// The next `count` replies, each a failure of `bundle_readiness`, by seq.
async fn failures(
    rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>,
    count: usize,
) -> Vec<(Seq, String)> {
    let mut failures = Vec::new();
    for _ in 0..count {
        let reply = next_reply(rx, Duration::from_secs(30)).await;
        match reply.reply {
            StoreReply::Failed { request, message } => {
                assert_eq!(
                    request,
                    StoreRequest::BundleReadiness { refresh: false }.name()
                );
                failures.push((reply.seq, message));
            }
            other => panic!("a read that failed answers with its failure: {other:?}"),
        }
    }
    failures.sort();
    failures
}

/// A read that panics answers every request joined to it with the `bundle_readiness`
/// failure, once each, and frees the read for the next request.
#[tokio::test]
async fn a_panicked_read_answers_every_joined_request() {
    let state = ReadyShared::default();
    let (tx, mut rx) = mpsc::unbounded_channel();

    let ReadyAsk::Read(read) = ask(&state, &tx, 1) else {
        panic!("a cold cache starts a read");
    };
    assert!(
        matches!(ask(&state, &tx, 2), ReadyAsk::Joined),
        "a second request joins it"
    );
    assert!(
        matches!(ask_as(&state, &tx, 3, true), ReadyAsk::Joined),
        "a refresh waits for the read that follows it"
    );
    let task = tokio::spawn(answering(
        "bundle readiness",
        async move {
            let _read = read;
            tokio::task::yield_now().await;
            panic!("a read that panics");
        },
        None,
    ));
    task.await.expect("answering catches the panic");

    let failures = failures(&mut rx, 3).await;
    assert_eq!(
        failures.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
        vec![1, 2, 3],
        "every joined request is answered, the refresh owed a second read too"
    );
    assert!(rx.try_recv().is_err(), "answered once each");
    assert!(
        matches!(ask(&state, &tx, 4), ReadyAsk::Read(_)),
        "the panicked read is free again, and nothing was cached"
    );
}

/// A read that cannot start (its spec could not be read) fails every joined request with
/// its own sentence, and caches nothing.
#[tokio::test]
async fn a_failed_read_answers_every_joined_request_and_caches_nothing() {
    let state = ReadyShared::default();
    let (tx, mut rx) = mpsc::unbounded_channel();

    let ReadyAsk::Read(mut read) = ask(&state, &tx, 1) else {
        panic!("a cold cache starts a read");
    };
    assert!(matches!(ask(&state, &tx, 2), ReadyAsk::Joined));
    assert!(matches!(ask_as(&state, &tx, 3, true), ReadyAsk::Joined));
    read.fail("the probe spec could not be read");
    drop(read);

    let failures = failures(&mut rx, 3).await;
    let said = "the probe spec could not be read".to_owned();
    assert_eq!(
        failures,
        vec![(1, said.clone()), (2, said.clone()), (3, said)],
        "the refresh owed a second read is answered too"
    );
    assert!(rx.try_recv().is_err(), "answered once each");
    assert!(
        matches!(ask(&state, &tx, 4), ReadyAsk::Read(_)),
        "a failure is not cached"
    );
}

/// `run_bundle_readiness` itself: a spec that cannot be read (the store is unreachable)
/// fails every request joined to the read with the store's own sentence, and caches
/// nothing, so the next request reads.
#[tokio::test]
async fn an_unreadable_spec_fails_every_joined_request_and_caches_nothing() {
    let identity = htui_store::Identity {
        box_id: BoxId::new(),
        hostname: "HTUI-TEST".to_owned(),
    };
    let pg = htui_store::PgStore::lazy(
        "postgres://nobody:nothing@127.0.0.1:1/none",
        &identity,
        Duration::from_millis(250),
    )
    .expect("a lazy pool opens no socket");
    let root = tempfile::tempdir().expect("temp root");
    let cache = htui_store::CacheStore::open(root.path(), "bundle-ready-fail", 1)
        .await
        .expect("a throwaway mirror");
    let unreachable = Backend::Online {
        pg: pg.clone(),
        cache: cache.clone(),
    };
    let rig = Rig::open();
    let mut runtime = rig.runtime();
    let (tx, mut rx) = mpsc::unbounded_channel();

    for seq in [1, 2] {
        let served = ready_at(&mut runtime, &unreachable, &tx, seq, false).await;
        assert!(matches!(served, Served::Deferred), "{served:?}");
    }
    let failed = failures(&mut rx, 2).await;
    assert_eq!(
        failed.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
        vec![1, 2],
        "every request joined to the read is answered"
    );
    assert!(
        failed.iter().all(|(_, message)| !message.is_empty()),
        "with the store's own sentence: {failed:?}"
    );
    runtime.finish_background(Duration::from_secs(5)).await;
    assert!(rx.try_recv().is_err(), "answered once each");
    assert_eq!(
        rig.daemon_runs(),
        0,
        "no tool was asked for a spec it never had"
    );
    assert!(
        lock_ready(&runtime.bundle_ready).cached.is_none(),
        "a failure is not cached"
    );

    // The next request, over a store that answers, reads.
    let served = ready_at(&mut runtime, &demo_backend(), &tx, 3, false).await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    assert_rig_rows(&ready_reply(&mut rx, 3).await);
    runtime.finish_background(Duration::from_secs(5)).await;
    pg.close().await;
    cache.close().await;
}

/// Which request is owed which read, at the state: a refresh that asks during a read is
/// owed one that starts after the read lands (and one that asks during that, a third); the
/// requests waiting on a read get its rows; the rows of a read that another follows are
/// not cached.
#[tokio::test]
async fn a_refresh_asked_during_a_read_is_owed_a_read_that_starts_after_it() {
    fn rows(tag: &str) -> Vec<EntryStatus> {
        vec![EntryStatus {
            key: tag.to_owned(),
            readiness: Readiness::Ready,
            installed: None,
            path: None,
            daemon_version: None,
            llm: htui_core::model::LlmSeen::NotProbed,
            detail: String::new(),
            read_at: DateTime::<Utc>::UNIX_EPOCH,
        }]
    }
    async fn answered(rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>, want: &[Seq], tag: &str) {
        let mut seqs = Vec::new();
        for _ in want {
            let reply = next_reply(rx, Duration::from_secs(5)).await;
            match reply.reply {
                StoreReply::BundleReadiness(got) => assert_eq!(got, rows(tag)),
                other => panic!("rows of `{tag}`: {other:?}"),
            }
            seqs.push(reply.seq);
        }
        seqs.sort_unstable();
        assert_eq!(seqs, want, "`{tag}` answers {want:?}");
        assert!(rx.try_recv().is_err(), "and nobody else");
    }

    let state = ReadyShared::default();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let ReadyAsk::Read(mut read) = ask(&state, &tx, 1) else {
        panic!("a cold cache starts a read");
    };
    assert!(matches!(ask_as(&state, &tx, 2, true), ReadyAsk::Joined));
    assert!(matches!(ask(&state, &tx, 3), ReadyAsk::Joined));

    let now = Utc::now();
    let first = rows("first");
    assert!(read.land(first, now), "a refresh is owed a second read");
    answered(&mut rx, &[1, 3], "first").await;
    assert!(
        matches!(ask(&state, &tx, 4), ReadyAsk::Joined),
        "the first rows are not cached while a second read is owed"
    );
    assert!(
        matches!(ask_as(&state, &tx, 5, true), ReadyAsk::Joined),
        "a refresh asked during the second read is owed a third"
    );

    assert!(read.land(rows("second"), now), "the third read is owed");
    answered(&mut rx, &[2, 4], "second").await;
    assert!(!read.land(rows("third"), now), "nothing more is owed");
    answered(&mut rx, &[5], "third").await;
    assert!(
        matches!(ask(&state, &tx, 6), ReadyAsk::Cached(cached) if cached == rows("third")),
        "the last read is the cache"
    );
}
