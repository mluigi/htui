//! The tool fixtures (MOD-179 M1 T5) and the tool versions, plan and install cases (MOD-179 M2 T1).

use super::*;

/// The release asset's name; a `.zip`, which [`stored_zip_named`] builds without a dependency.
const TOOL_ASSET: &str = "faketool-1.2.3-test.zip";

/// One `faketool` entry, from a GitHub-style release, through an archive for this platform.
fn test_tool_seed() -> ToolSeed {
    serde_json::from_value(json!({
        "tools": {
            TOOL_KEY: {
                "probe": TOOL_KEY,
                "license": "MIT",
                "latest": { "kind": "github_release", "repo": "owner/faketool" },
                "sources": [{
                    "kind": "archive",
                    "assets": {
                        htui_agent::probe::platform_key(): {
                            "asset": TOOL_ASSET,
                            "cmd": TOOL_KEY
                        }
                    },
                    "checksums": "checksums.txt"
                }]
            }
        }
    }))
    .expect("the test seed deserialises")
}

/// The stored `box_probe_spec` overlay that adds `faketool` as a presence-only tool.
fn tool_probe_overlay() -> Value {
    json!({ "tools": { TOOL_KEY: { "kind": "path", "names": [TOOL_KEY] } } })
}

/// The archive every passing case serves: `faketool` at its root, never executed.
fn tool_archive() -> Vec<u8> {
    stored_zip_named(TOOL_KEY, b"#!/bin/sh\necho faketool\n")
}

/// Lowercase hex SHA-256, the checksums file's spelling.
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Scripts the release, its checksums file and the asset, served as `asset`.
fn tool_release(fixture: &Fixture, asset: Route) {
    let path = format!("/dl/{TOOL_ASSET}");
    fixture.route(
        "/repos/owner/faketool/releases/latest",
        Route {
            status: 200,
            body: serde_json::to_vec(&json!({
                "tag_name": format!("v{TOOL_VERSION}"),
                "assets": [
                    { "name": TOOL_ASSET, "browser_download_url": fixture.url(&path) },
                    {
                        "name": "checksums.txt",
                        "browser_download_url": fixture.url("/dl/checksums.txt")
                    },
                ],
            }))
            .expect("a JSON value serialises"),
            ..Route::default()
        },
    );
    fixture.route(
        "/dl/checksums.txt",
        Route {
            status: 200,
            body: format!("{}  {TOOL_ASSET}\n", sha256_hex(&asset.body)).into_bytes(),
            ..Route::default()
        },
    );
    fixture.route(&path, asset);
}

/// The demo world with the overlay stored, so the box probe runs `faketool`.
fn tool_store() -> MemStore {
    let store = MemStore::demo();
    store.set_app_setting(box_probe::spec::SETTING_KEY, tool_probe_overlay());
    store
}

/// The install root of a tool case: `<tmp>/root`.
fn tool_root(tmp: &std::path::Path) -> std::path::PathBuf {
    tmp.join("root")
}

/// A runtime that reads releases from `fixture`, installs under `<tmp>/root`, probes the fake
/// box under `tmp` and offers only [`test_tool_seed`]'s tool.
fn tool_runtime(
    fixture: &Fixture,
    tmp: &std::path::Path,
    hardware: Arc<dyn HardwareSource>,
) -> AgentRuntime {
    let root = tool_root(tmp);
    AgentRuntime::new(DriverFactory::new())
        .with_installer(InstallConfig {
            github_api_base: fixture.base(),
            pypi_base: fixture.base(),
            disk_override: Some(u64::MAX / 2),
            ..InstallConfig::new(fixture.base(), Some(root))
        })
        .with_probe_env(fake_env(tmp), hardware)
        .with_tool_seed(test_tool_seed())
}

/// Serves a `ToolInstallPlan` at `seq` and returns the plan its one frame carries.
async fn tool_plan_through(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
    rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>,
    seq: Seq,
) -> ToolPlan {
    let served = runtime
        .serve(
            backend,
            tx,
            &envelope(
                seq,
                StoreRequest::ToolInstallPlan {
                    key: TOOL_KEY.to_owned(),
                },
            ),
        )
        .await;
    assert!(
        matches!(served, Served::Deferred),
        "the pre-flight answers from its own task: {served:?}"
    );
    let reply = next_reply(rx, Duration::from_secs(30)).await;
    assert_eq!(reply.seq, seq, "the plan answers its own request");
    match reply.reply {
        StoreReply::Install(InstallFrame::ToolPlan(plan)) => *plan,
        other => panic!("a tool pre-flight answers with a tool plan: {other:?}"),
    }
}

/// Waits for the pre-flight's task to end after its frame, so the confirm finds the claim
/// free rather than racing the task's last instructions.
async fn plan_task_ends(runtime: &AgentRuntime) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while runtime.install_running() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the pre-flight task ends after its frame");
}

// -----------------------------------------------------------------------------------------
// MOD-179 M2 T1: the latest-version read and its cache (M2-D2)
// -----------------------------------------------------------------------------------------

/// The fixture path of the test seed's one latest read.
const TOOL_RELEASE_GET: &str = "GET /repos/owner/faketool/releases/latest";

/// How many latest reads `fixture` has answered.
fn release_gets(fixture: &Fixture) -> usize {
    fixture
        .lines()
        .iter()
        .filter(|line| line.as_str() == TOOL_RELEASE_GET)
        .count()
}

/// The release scripted as every passing tool case scripts it.
fn tool_release_served(fixture: &Fixture) {
    tool_release(
        fixture,
        Route {
            status: 200,
            body: tool_archive(),
            ..Route::default()
        },
    );
}

/// Serves a `ToolVersions` at `seq`.
async fn tool_versions_at(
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
            &envelope(seq, StoreRequest::ToolVersions { refresh }),
        )
        .await
}

/// The rows of the next reply, which must answer `seq` with `ToolVersions`.
async fn tool_versions_reply(
    rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>,
    seq: Seq,
) -> Vec<ToolLatest> {
    let reply = next_reply(rx, Duration::from_secs(30)).await;
    assert_eq!(reply.seq, seq, "the read answers its own request");
    match reply.reply {
        StoreReply::ToolVersions(rows) => rows,
        other => panic!("a latest read answers with versions: {other:?}"),
    }
}

/// The rows of an answer served at once, from the cache.
fn tool_versions_cached(served: Served) -> Vec<ToolLatest> {
    match served {
        Served::Reply(StoreReply::ToolVersions(rows)) => rows,
        other => panic!("a fresh cache answers at once: {other:?}"),
    }
}

/// The test seed's one row, read as `Ok(TOOL_VERSION)`.
fn assert_one_current_row(rows: &[ToolLatest]) {
    assert_eq!(rows.len(), 1, "one row per seed key: {rows:?}");
    assert_eq!(rows[0].key, TOOL_KEY);
    assert_eq!(rows[0].probe, TOOL_KEY);
    assert_eq!(rows[0].latest, Ok(TOOL_VERSION.to_owned()));
}

/// M2-D2: a cold cache spawns one read per seed key and answers once, at its own address.
#[tokio::test]
async fn tool_versions_reads_every_seed_key_and_answers_once() {
    let fixture = Fixture::start().await;
    tool_release_served(&fixture);
    let tmp = tempfile::tempdir().expect("a temporary box");
    let backend = Backend::memory(tool_store());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware());
    let (tx, mut rx) = mpsc::unbounded_channel();

    let served = tool_versions_at(&mut runtime, &backend, &tx, 1, false).await;
    assert!(
        matches!(served, Served::Deferred),
        "a cold read answers from its own task: {served:?}"
    );
    assert_one_current_row(&tool_versions_reply(&mut rx, 1).await);
    assert_eq!(fixture.lines(), vec![TOOL_RELEASE_GET.to_owned()]);

    runtime.finish_background(Duration::from_secs(5)).await;
    assert!(rx.try_recv().is_err(), "a latest read answers exactly once");
}

/// M2-D2: inside the TTL the cache answers at once and the network is not touched.
#[tokio::test]
async fn tool_versions_answers_from_the_cache_inside_the_ttl() {
    let fixture = Fixture::start().await;
    tool_release_served(&fixture);
    let tmp = tempfile::tempdir().expect("a temporary box");
    let backend = Backend::memory(tool_store());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware());
    let (tx, mut rx) = mpsc::unbounded_channel();

    tool_versions_at(&mut runtime, &backend, &tx, 1, false).await;
    let first = tool_versions_reply(&mut rx, 1).await;
    let second =
        tool_versions_cached(tool_versions_at(&mut runtime, &backend, &tx, 2, false).await);

    assert_eq!(second, first, "the cache hands back what the read stored");
    assert_eq!(release_gets(&fixture), 1, "no second GET inside the TTL");
    runtime.finish_background(Duration::from_secs(5)).await;
}

/// M2-D2b: `refresh` reads again although every entry is fresh.
#[tokio::test]
async fn tool_versions_with_refresh_reads_again() {
    let fixture = Fixture::start().await;
    tool_release_served(&fixture);
    let tmp = tempfile::tempdir().expect("a temporary box");
    let backend = Backend::memory(tool_store());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware());
    let (tx, mut rx) = mpsc::unbounded_channel();

    tool_versions_at(&mut runtime, &backend, &tx, 1, false).await;
    tool_versions_reply(&mut rx, 1).await;
    let served = tool_versions_at(&mut runtime, &backend, &tx, 2, true).await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    assert_one_current_row(&tool_versions_reply(&mut rx, 2).await);

    assert_eq!(release_gets(&fixture), 2, "a refresh is a second GET");
    runtime.finish_background(Duration::from_secs(5)).await;
}

/// M2-D2: an `Ok` entry older than [`TOOL_LATEST_TTL`] is read again.
#[tokio::test]
async fn tool_versions_reads_a_stale_entry_again() {
    let fixture = Fixture::start().await;
    tool_release_served(&fixture);
    let tmp = tempfile::tempdir().expect("a temporary box");
    let backend = Backend::memory(tool_store());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware());
    let (tx, mut rx) = mpsc::unbounded_channel();

    tool_versions_at(&mut runtime, &backend, &tx, 1, false).await;
    tool_versions_reply(&mut rx, 1).await;
    runtime.backdate_tool_latest(
        chrono::Duration::from_std(TOOL_LATEST_TTL).expect("an hour fits")
            + chrono::Duration::seconds(1),
    );
    let served = tool_versions_at(&mut runtime, &backend, &tx, 2, false).await;
    assert!(
        matches!(served, Served::Deferred),
        "a stale entry is read again: {served:?}"
    );
    assert_one_current_row(&tool_versions_reply(&mut rx, 2).await);

    assert_eq!(release_gets(&fixture), 2);
    runtime.finish_background(Duration::from_secs(5)).await;
}

/// M2-D2: a release that cannot be read is a `latest unknown` row of a `ToolVersions` reply,
/// never a failed request: the view says which tool, and why.
#[tokio::test]
async fn tool_versions_an_unreachable_release_is_latest_unknown_not_a_failed_request() {
    let fixture = Fixture::start().await;
    fixture.route(
        "/repos/owner/faketool/releases/latest",
        Route {
            status: 500,
            ..Route::default()
        },
    );
    let tmp = tempfile::tempdir().expect("a temporary box");
    let backend = Backend::memory(tool_store());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware());
    let (tx, mut rx) = mpsc::unbounded_channel();

    let served = tool_versions_at(&mut runtime, &backend, &tx, 1, false).await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    let rows = tool_versions_reply(&mut rx, 1).await;

    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].key, TOOL_KEY);
    assert_eq!(rows[0].probe, TOOL_KEY);
    assert!(
        matches!(&rows[0].latest, Err(reason) if !reason.is_empty()),
        "an unreadable release is an Err row with its reason: {rows:?}"
    );
    runtime.finish_background(Duration::from_secs(5)).await;
    assert!(rx.try_recv().is_err(), "answered once");
}

/// M2-D2: a failed read is cached for [`TOOL_LATEST_RETRY`] only, then read again.
#[tokio::test]
async fn tool_versions_retries_a_failed_read_after_the_short_ttl() {
    // No release route yet: the read answers 404.
    let fixture = Fixture::start().await;
    let tmp = tempfile::tempdir().expect("a temporary box");
    let backend = Backend::memory(tool_store());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware());
    let (tx, mut rx) = mpsc::unbounded_channel();

    tool_versions_at(&mut runtime, &backend, &tx, 1, false).await;
    let failed = tool_versions_reply(&mut rx, 1).await;
    assert!(failed[0].latest.is_err(), "{failed:?}");
    let gets = release_gets(&fixture);

    // Inside the short TTL the failure is answered from the cache, with no GET.
    let cached =
        tool_versions_cached(tool_versions_at(&mut runtime, &backend, &tx, 2, false).await);
    assert_eq!(cached, failed);
    assert_eq!(
        release_gets(&fixture),
        gets,
        "a failure is not retried at once"
    );

    // Past it, and still inside the long TTL, it is read again.
    tool_release_served(&fixture);
    runtime.backdate_tool_latest(
        chrono::Duration::from_std(TOOL_LATEST_RETRY).expect("minutes fit")
            + chrono::Duration::seconds(1),
    );
    let served = tool_versions_at(&mut runtime, &backend, &tx, 3, false).await;
    assert!(
        matches!(served, Served::Deferred),
        "a failure past the short TTL is read again: {served:?}"
    );
    assert_one_current_row(&tool_versions_reply(&mut rx, 3).await);
    assert_eq!(release_gets(&fixture), gets + 1);
    runtime.finish_background(Duration::from_secs(5)).await;
}

/// M2-D2: a tool plan's latest read seeds the cache, so the re-read after `ToolDone` costs
/// no request.
#[tokio::test]
async fn tool_versions_a_tool_plan_seeds_the_cache() {
    let fixture = Fixture::start().await;
    tool_release_served(&fixture);
    let tmp = tempfile::tempdir().expect("a temporary box");
    let backend = Backend::memory(tool_store());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware());
    let (tx, mut rx) = mpsc::unbounded_channel();

    tool_plan_through(&mut runtime, &backend, &tx, &mut rx, 1).await;
    plan_task_ends(&runtime).await;
    let rows = tool_versions_cached(tool_versions_at(&mut runtime, &backend, &tx, 2, false).await);

    assert_one_current_row(&rows);
    assert_eq!(release_gets(&fixture), 1, "the plan's read is the only one");
    runtime.finish_background(Duration::from_secs(5)).await;
}

/// M2-D2: the read takes no install claim, and a claim held does not refuse it.
#[tokio::test]
async fn tool_versions_takes_no_install_claim() {
    let fixture = Fixture::start().await;
    slow_tool_release(&fixture);
    let tmp = tempfile::tempdir().expect("a temporary box");
    let backend = Backend::memory(tool_store());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware());
    let (tx, mut rx) = mpsc::unbounded_channel();

    let served = tool_versions_at(&mut runtime, &backend, &tx, 1, false).await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    assert!(!runtime.install_running(), "a latest read is no install");

    let planned = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                2,
                StoreRequest::ToolInstallPlan {
                    key: TOOL_KEY.to_owned(),
                },
            ),
        )
        .await;
    assert!(
        matches!(planned, Served::Deferred),
        "a running latest read does not refuse a tool plan: {planned:?}"
    );
    assert!(runtime.install_running());

    let read = tool_versions_at(&mut runtime, &backend, &tx, 3, true).await;
    assert!(
        matches!(read, Served::Deferred),
        "a held install claim does not refuse a latest read: {read:?}"
    );

    let mut seqs = Vec::new();
    for _ in 0..3 {
        let reply = next_reply(&mut rx, Duration::from_secs(30)).await;
        match (reply.seq, &reply.reply) {
            (1 | 3, StoreReply::ToolVersions(rows)) => assert_one_current_row(rows),
            (2, StoreReply::Install(InstallFrame::ToolPlan(_))) => {}
            (seq, other) => panic!("an unexpected answer at {seq}: {other:?}"),
        }
        seqs.push(reply.seq);
    }
    seqs.sort_unstable();
    assert_eq!(seqs, vec![1, 2, 3], "each request answered once");
    runtime.finish_background(Duration::from_secs(5)).await;
}

/// The release scripted as [`tool_release_served`] scripts it, its document arriving in two
/// halves a second apart: every read of it is still running when the next request is served.
fn slow_tool_release(fixture: &Fixture) {
    tool_release_served(fixture);
    let mut release = fixture
        .routes
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get("/repos/owner/faketool/releases/latest")
        .cloned()
        .expect("the release is scripted");
    release.chunk_delay = Duration::from_secs(1);
    fixture.route("/repos/owner/faketool/releases/latest", release);
}

/// The next two replies, each a `ToolVersions` carrying the seed's one current row, by seq.
async fn two_tool_versions_replies(rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>) -> Vec<Seq> {
    let mut seqs = Vec::new();
    for _ in 0..2 {
        let reply = next_reply(rx, Duration::from_secs(30)).await;
        match &reply.reply {
            StoreReply::ToolVersions(rows) => assert_one_current_row(rows),
            other => panic!("a joined read answers with versions: {other:?}"),
        }
        seqs.push(reply.seq);
    }
    seqs.sort_unstable();
    seqs
}

/// Review L1: a second request on a cold cache, while the first one's read is in flight,
/// joins that read: one release GET, and each request answered once at its own address.
#[tokio::test]
async fn tool_versions_a_second_request_joins_the_read_in_flight() {
    let fixture = Fixture::start().await;
    slow_tool_release(&fixture);
    let tmp = tempfile::tempdir().expect("a temporary box");
    let backend = Backend::memory(tool_store());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware());
    let (tx, mut rx) = mpsc::unbounded_channel();

    let first = tool_versions_at(&mut runtime, &backend, &tx, 1, false).await;
    let second = tool_versions_at(&mut runtime, &backend, &tx, 2, false).await;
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

    assert_eq!(two_tool_versions_replies(&mut rx).await, vec![1, 2]);
    runtime.finish_background(Duration::from_secs(5)).await;
    assert_eq!(release_gets(&fixture), 1, "one read serves both requests");
    assert!(rx.try_recv().is_err(), "each request is answered once");
}

/// Review L1: `refresh` while a read is in flight joins it rather than starting a second.
#[tokio::test]
async fn tool_versions_a_refresh_joins_the_read_in_flight() {
    let fixture = Fixture::start().await;
    slow_tool_release(&fixture);
    let tmp = tempfile::tempdir().expect("a temporary box");
    let backend = Backend::memory(tool_store());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware());
    let (tx, mut rx) = mpsc::unbounded_channel();

    tool_versions_at(&mut runtime, &backend, &tx, 1, false).await;
    let refreshed = tool_versions_at(&mut runtime, &backend, &tx, 2, true).await;
    assert!(matches!(refreshed, Served::Deferred), "{refreshed:?}");
    assert_eq!(runtime.background_len(), 1, "the refresh spawned nothing");

    assert_eq!(two_tool_versions_replies(&mut rx).await, vec![1, 2]);
    runtime.finish_background(Duration::from_secs(5)).await;
    assert_eq!(
        release_gets(&fixture),
        1,
        "the refresh joined the read in flight"
    );
    assert!(rx.try_recv().is_err(), "each request is answered once");

    // With nothing in flight, a refresh reads again.
    let again = tool_versions_at(&mut runtime, &backend, &tx, 3, true).await;
    assert!(matches!(again, Served::Deferred), "{again:?}");
    assert_one_current_row(&tool_versions_reply(&mut rx, 3).await);
    assert_eq!(release_gets(&fixture), 2);
    runtime.finish_background(Duration::from_secs(5)).await;
}

/// Review L1: a read that panics answers every request joined to it with the `tool_versions`
/// failure, once each, and frees its keys for the next request to read.
#[tokio::test]
async fn tool_versions_a_panicked_read_answers_every_joined_request() {
    let reads = ToolReadsShared::default();
    let cache = ToolLatestCache::default();
    let entries: Vec<(String, ToolEntry)> = test_tool_seed().tools.into_iter().collect();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let ask = |seq: Seq| {
        ask_tool_versions(
            &reads,
            &cache,
            &tx,
            ReplyAddr {
                seq,
                origin: Origin::Tab(crate::ui::tabs::TabId("settings")),
            },
            &entries,
            false,
            Utc::now(),
        )
    };

    let ToolAsk::Read(read) = ask(1) else {
        panic!("a cold cache starts a read");
    };
    assert!(
        matches!(ask(2), ToolAsk::Joined),
        "a second request joins it"
    );
    let task = tokio::spawn(answering(
        "tool versions",
        async move {
            let _read = read;
            tokio::task::yield_now().await;
            panic!("a read that panics");
        },
        None,
    ));
    task.await.expect("answering catches the panic");

    let mut seqs = Vec::new();
    for _ in 0..2 {
        let reply = next_reply(&mut rx, Duration::from_secs(5)).await;
        match &reply.reply {
            StoreReply::Failed { request, .. } => assert_eq!(*request, "tool_versions"),
            other => panic!("a panicked read's last word is its failure: {other:?}"),
        }
        seqs.push(reply.seq);
    }
    seqs.sort_unstable();
    assert_eq!(seqs, vec![1, 2], "every joined request is answered");
    assert!(rx.try_recv().is_err(), "answered once each");
    assert!(
        matches!(ask(3), ToolAsk::Read(_)),
        "the panicked read's keys are free again"
    );
}

/// M2-D2: a runtime with no installer refuses the read by its own name.
#[tokio::test]
async fn tool_versions_without_an_installer_is_refused_by_name() {
    let backend = Backend::memory(tool_store());
    let mut runtime = AgentRuntime::new(DriverFactory::new()).with_tool_seed(test_tool_seed());
    let (tx, _rx) = mpsc::unbounded_channel();

    match tool_versions_at(&mut runtime, &backend, &tx, 1, false).await {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "tool_versions");
            assert!(
                message.ends_with("this runtime has no installer"),
                "the refusal says why: {message}"
            );
        }
        other => panic!("no installer is a refusal: {other:?}"),
    }
    assert_eq!(runtime.background_len(), 0, "nothing was spawned");
}

/// MOD-179 D11: a tool pre-flight is one request answered once, with the plan, at its own
/// address, under the install claim.
#[tokio::test]
async fn a_tool_plan_answers_one_tool_plan_frame() {
    let fixture = Fixture::start().await;
    let archive = tool_archive();
    tool_release(
        &fixture,
        Route {
            status: 200,
            body: archive.clone(),
            ..Route::default()
        },
    );
    let tmp = tempfile::tempdir().expect("a temporary box");
    let backend = Backend::memory(tool_store());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware());
    let (tx, mut rx) = mpsc::unbounded_channel();

    let plan = tool_plan_through(&mut runtime, &backend, &tx, &mut rx, 1).await;

    assert_eq!(plan.key, TOOL_KEY);
    assert_eq!(plan.probe, TOOL_KEY);
    assert_eq!(plan.latest, TOOL_VERSION);
    assert_eq!(plan.installed, None, "the box has no faketool yet");
    let htui_agent::install::tool::ToolRoute::Archive {
        version,
        sha256,
        root,
        ..
    } = &plan.route
    else {
        panic!(
            "the test seed's only source is an archive: {:?}",
            plan.route
        );
    };
    assert_eq!(version, TOOL_VERSION);
    assert_eq!(sha256.as_deref(), Some(sha256_hex(&archive).as_str()));
    assert_eq!(root, &tool_root(tmp.path()));
    assert_eq!(
        fixture.lines(),
        vec![
            "GET /repos/owner/faketool/releases/latest".to_owned(),
            "GET /dl/checksums.txt".to_owned(),
            format!("HEAD /dl/{TOOL_ASSET}"),
        ],
        "one release read, one checksums read, one HEAD and no asset byte"
    );

    runtime.finish_background(Duration::from_secs(5)).await;
    assert!(rx.try_recv().is_err(), "a pre-flight answers exactly once");
    assert!(!runtime.install_running(), "the claim ends with the task");
}

/// MOD-179: a key the seed does not list is refused with the pre-flight's own sentence, naming
/// the key, before anything is spawned or requested.
#[tokio::test]
async fn an_unknown_tool_key_is_refused_by_name() {
    let fixture = Fixture::start().await;
    let tmp = tempfile::tempdir().expect("a temporary box");
    let backend = Backend::memory(tool_store());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware());
    let (tx, _rx) = mpsc::unbounded_channel();

    for request in [
        StoreRequest::ToolInstallPlan {
            key: "no-such-tool".to_owned(),
        },
        StoreRequest::ToolInstallConfirm {
            plan: Box::new(ToolPlan {
                key: "no-such-tool".to_owned(),
                ..demo_tool_plan(tool_root(tmp.path()), fixture.url("/dl/x.zip"))
            }),
        },
    ] {
        let name = request.name();
        let served = runtime.serve(&backend, &tx, &envelope(1, request)).await;
        match served {
            Served::Reply(StoreReply::Failed { request, message }) => {
                assert_eq!(request, name);
                assert!(
                    message.contains("no tool `no-such-tool`"),
                    "the refusal names the key: {message}"
                );
            }
            other => panic!("an unknown key is refused, not planned: {other:?}"),
        }
    }
    assert!(!runtime.install_running());
    assert_eq!(runtime.background_len(), 0);
    assert!(
        fixture.lines().is_empty(),
        "and nothing was asked of the network: {:?}",
        fixture.lines()
    );
}

/// MOD-179 D4, D11: one confirm, many frames at its own `seq`, and the whole re-probe
/// recorded **before** `ToolDone`, so the box lists the tool the moment the frame arrives.
#[cfg(unix)]
#[tokio::test]
async fn a_tool_confirm_streams_progress_then_done_and_the_box_lists_the_tool() {
    let fixture = Fixture::start().await;
    tool_release(
        &fixture,
        Route {
            status: 200,
            body: tool_archive(),
            ..Route::default()
        },
    );
    let tmp = tempfile::tempdir().expect("a temporary box");
    let store = tool_store();
    let backend = Backend::memory(store.clone());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let before = this_box_record(&store).await;
    assert!(before.tools.iter().all(|tool| tool.name != TOOL_KEY));

    let plan = tool_plan_through(&mut runtime, &backend, &tx, &mut rx, 1).await;
    plan_task_ends(&runtime).await;
    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                2,
                StoreRequest::ToolInstallConfirm {
                    plan: Box::new(plan),
                },
            ),
        )
        .await;
    assert!(
        matches!(served, Served::Deferred),
        "the install answers from its own task: {served:?}"
    );
    assert!(runtime.install_running(), "installing holds the claim");

    let mut frames = Vec::new();
    let outcome = loop {
        let reply = next_reply(&mut rx, Duration::from_secs(60)).await;
        assert_eq!(
            reply.seq, 2,
            "every frame carries the confirm's seq: {:?}",
            reply.reply
        );
        match reply.reply {
            StoreReply::Install(InstallFrame::ToolDone(outcome)) => break outcome,
            StoreReply::Install(frame @ InstallFrame::Progress { .. }) => frames.push(frame),
            other => panic!("a tool install answers with progress then done: {other:?}"),
        }
    };
    assert!(!frames.is_empty(), "the stream says where it got to");

    // Read before the task is joined: what a box read issued on `ToolDone` sees.
    let after = this_box_record(&store).await;
    assert!(
        after.tools.iter().any(|tool| tool.name == TOOL_KEY),
        "the re-probe was recorded before the terminal frame: {:?}",
        after.tools
    );
    match *outcome {
        ToolOutcome::Installed { key, probe, .. } => {
            assert_eq!(key, TOOL_KEY);
            assert!(probe.tools.iter().any(|tool| tool.name == TOOL_KEY));
        }
        other @ ToolOutcome::Failed { .. } => {
            panic!("the box probe finds the linked tool: {other:?}")
        }
    }
    assert!(
        htui_agent::install::tool::bin_dir(&tool_root(tmp.path()))
            .join(TOOL_KEY)
            .exists(),
        "the tool is linked from <root>/tools/bin"
    );

    runtime.finish_background(Duration::from_secs(5)).await;
    assert!(!runtime.install_running(), "the claim ends with the task");
}

/// MOD-179 D11: a tool install and a box probe both write `box_tool`, so each refuses while
/// the other holds the claim, in both directions.
#[tokio::test]
async fn a_tool_install_and_a_box_probe_exclude_each_other() {
    // A tool pre-flight holds the claim: the release read never answers inside this case.
    let fixture = Fixture::start().await;
    fixture.route(
        "/repos/owner/faketool/releases/latest",
        Route {
            status: 200,
            delay: Duration::from_secs(30),
            ..Route::default()
        },
    );
    let tmp = tempfile::tempdir().expect("a temporary box");
    let backend = Backend::memory(tool_store());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware());
    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                1,
                StoreRequest::ToolInstallPlan {
                    key: TOOL_KEY.to_owned(),
                },
            ),
        )
        .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    assert!(runtime.install_running());
    let refused = runtime
        .serve(&backend, &tx, &envelope(2, StoreRequest::ProbeBox))
        .await;
    match refused {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, StoreRequest::ProbeBox.name());
            assert!(
                message.ends_with(&format!(
                    "an install is already running for tool `{TOOL_KEY}`"
                )),
                "the refusal names the tool holding the claim: {message}"
            );
        }
        other => panic!("a box probe is refused while a tool install runs: {other:?}"),
    }
    assert!(!runtime.box_probe_running());
    runtime.shutdown(Duration::ZERO).await;

    // A box probe holds the claim: its hardware read waits on the gate.
    let fixture = Fixture::start().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let tmp = tempfile::tempdir().expect("a temporary box");
    let mut runtime = tool_runtime(
        &fixture,
        tmp.path(),
        Arc::new(GatedHardware {
            gate: Arc::clone(&gate),
        }),
    );
    let served = runtime
        .serve(&backend, &tx, &envelope(3, StoreRequest::ProbeBox))
        .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    assert!(runtime.box_probe_running());
    let refused = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                4,
                StoreRequest::ToolInstallPlan {
                    key: TOOL_KEY.to_owned(),
                },
            ),
        )
        .await;
    match refused {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "tool_install_plan");
            assert!(message.ends_with(BOX_PROBE_RUNNING), "{message}");
        }
        other => panic!("a tool install is refused while a box probe runs: {other:?}"),
    }
    assert!(!runtime.install_running());
    assert!(
        fixture.lines().is_empty(),
        "the refusal came before the network: {:?}",
        fixture.lines()
    );
    gate.notify_one();
    runtime.finish_background(Duration::from_secs(10)).await;
}

/// MOD-179 D11: `InstallCancel` stops a tool install through the shared claim: answered
/// `Cancelling` at once, and the install's own stream ends `Cancelled` with nothing promoted
/// and nothing recorded.
///
/// The cancel is served only once a `Downloading` frame says bytes have arrived (R1b): served
/// any earlier it would trip the token before the task was first polled, and the case would
/// prove a cancel of an install that never started rather than one mid-stream.
#[tokio::test]
async fn install_cancel_stops_a_tool_install() {
    let fixture = Fixture::start().await;
    // Half the body, then a pause: the download is mid-stream when the token trips.
    tool_release(
        &fixture,
        Route {
            status: 200,
            body: tool_archive(),
            chunk_delay: Duration::from_secs(30),
            ..Route::default()
        },
    );
    let tmp = tempfile::tempdir().expect("a temporary box");
    let store = tool_store();
    let backend = Backend::memory(store.clone());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware());
    // Every chunk is a frame: the half that has arrived is said at once, not 250 ms later.
    runtime
        .installer
        .as_mut()
        .expect("the tool runtime installs")
        .progress_every = Duration::ZERO;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let before = this_box_record(&store).await;

    let plan = tool_plan_through(&mut runtime, &backend, &tx, &mut rx, 1).await;
    plan_task_ends(&runtime).await;
    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                2,
                StoreRequest::ToolInstallConfirm {
                    plan: Box::new(plan),
                },
            ),
        )
        .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");

    // Mid-stream: the first half of the body has arrived and the second is 30 s away.
    loop {
        let reply = next_reply(&mut rx, Duration::from_secs(20)).await;
        assert_eq!(reply.seq, 2, "the stream keeps its own address: {reply:?}");
        match reply.reply {
            StoreReply::Install(InstallFrame::Progress {
                phase: htui_agent::InstallPhase::Downloading,
                done,
                ..
            }) if done > 0 => break,
            StoreReply::Install(InstallFrame::Progress { .. }) => {}
            other => panic!("the download is under way before the cancel: {other:?}"),
        }
    }
    let cancelled = runtime
        .serve(&backend, &tx, &envelope(3, StoreRequest::InstallCancel))
        .await;
    assert!(
        matches!(
            cancelled,
            Served::Reply(StoreReply::Install(InstallFrame::Cancelling))
        ),
        "the shared cancel is answered at once: {cancelled:?}"
    );

    let last = loop {
        let reply = next_reply(&mut rx, Duration::from_secs(30)).await;
        assert_eq!(reply.seq, 2, "the stream keeps its own address: {reply:?}");
        if !matches!(
            reply.reply,
            StoreReply::Install(InstallFrame::Progress { .. })
        ) {
            break reply.reply;
        }
    };
    assert!(
        matches!(last, StoreReply::Install(InstallFrame::Cancelled)),
        "the task ends its own stream: {last:?}"
    );
    assert!(
        !htui_agent::install::tool::layout(&tool_root(tmp.path()))
            .version_dir(TOOL_KEY, TOOL_VERSION)
            .exists(),
        "a cancelled install promotes nothing"
    );
    let after = this_box_record(&store).await;
    assert_eq!(
        after.tools, before.tools,
        "and records no probe: there is nothing new to describe"
    );

    runtime.finish_background(Duration::from_secs(5)).await;
    assert!(!runtime.install_running());
}

/// Serves a `ToolInstallConfirm` for `plan` at `seq` and collects its stream to `ToolDone`,
/// reading this box's record the moment that frame lands, before the task is joined.
async fn tool_confirm_to_done(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
    rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>,
    store: &MemStore,
    (seq, plan): (Seq, ToolPlan),
) -> (ToolOutcome, htui_core::model::BoxRecord) {
    let served = runtime
        .serve(
            backend,
            tx,
            &envelope(
                seq,
                StoreRequest::ToolInstallConfirm {
                    plan: Box::new(plan),
                },
            ),
        )
        .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    loop {
        let reply = next_reply(rx, Duration::from_secs(60)).await;
        assert_eq!(
            reply.seq, seq,
            "only the install answers: {:?}",
            reply.reply
        );
        match reply.reply {
            StoreReply::Install(InstallFrame::ToolDone(outcome)) => {
                return (*outcome, this_box_record(store).await);
            }
            StoreReply::Install(InstallFrame::Progress { .. }) => {}
            other => panic!("a tool install answers with progress then done: {other:?}"),
        }
    }
}

/// `(name, version, path)` of every tool, by name: what a recorded probe and a box record
/// share.
fn tool_rows<'a>(
    rows: impl Iterator<Item = (&'a str, &'a str, &'a str)>,
) -> Vec<(&'a str, &'a str, &'a str)> {
    let mut rows: Vec<_> = rows.collect();
    rows.sort_unstable();
    rows
}

/// MOD-179 D4 (R1b coverage): a route that ran but whose box probe cannot see the tool — the
/// stored overlay no longer lists its probe key when the install runs — ends
/// `ToolOutcome::Failed`, and the whole
/// re-probe is still recorded **before** `ToolDone`: the box's tool set is the probe's, not
/// the one it had.
#[cfg(unix)]
#[tokio::test]
async fn a_tool_the_probe_cannot_see_fails_and_still_replaces_the_box_tools() {
    let fixture = Fixture::start().await;
    tool_release(
        &fixture,
        Route {
            status: 200,
            body: tool_archive(),
            ..Route::default()
        },
    );
    let tmp = tempfile::tempdir().expect("a temporary box");
    let store = tool_store();
    let backend = Backend::memory(store.clone());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let before = this_box_record(&store).await;
    assert!(
        !before.tools.is_empty(),
        "the demo box lists tools the fake env does not have"
    );

    let plan = tool_plan_through(&mut runtime, &backend, &tx, &mut rx, 1).await;
    plan_task_ends(&runtime).await;
    // The overlay goes between the plan and the confirm: the pre-flight refuses a key the
    // spec does not run, and the install reads the spec it probes with afresh.
    store.set_app_setting(box_probe::spec::SETTING_KEY, json!({}));
    let (outcome, after) =
        tool_confirm_to_done(&mut runtime, &backend, &tx, &mut rx, &store, (2, plan)).await;

    let ToolOutcome::Failed { key, probe, .. } = outcome else {
        panic!("a probe without the key cannot find the tool: {outcome:?}");
    };
    assert_eq!(key, TOOL_KEY);
    assert!(probe.tools.iter().all(|tool| tool.name != TOOL_KEY));
    assert_eq!(
        tool_rows(after.tools.iter().map(|tool| (
            tool.name.as_str(),
            tool.version.as_str(),
            tool.path.as_str()
        ))),
        tool_rows(probe.tools.iter().map(|tool| (
            tool.name.as_str(),
            tool.version.as_str(),
            tool.path.as_str()
        ))),
        "the box's tools are the re-probe's, replaced before the terminal frame"
    );
    assert_ne!(after.tools, before.tools, "and not the ones it had");

    runtime.finish_background(Duration::from_secs(5)).await;
    assert!(!runtime.install_running());
}

/// MOD-179 D4 (R1b coverage): a re-probe the writer refuses to record is the install's
/// failure, with no manual steps — there is nothing to do by hand about a row that did not
/// land — and never a `ToolDone` the box does not agree with. The task is driven directly,
/// with a writer over a store that has no box row, which is the one way to make
/// `record_box_probe` refuse after every pre-spawn check has passed.
#[cfg(unix)]
#[tokio::test]
async fn a_re_probe_the_writer_refuses_fails_the_tool_install() {
    let fixture = Fixture::start().await;
    tool_release(
        &fixture,
        Route {
            status: 200,
            body: tool_archive(),
            ..Route::default()
        },
    );
    let tmp = tempfile::tempdir().expect("a temporary box");
    let store = tool_store();
    let backend = Backend::memory(store.clone());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let before = this_box_record(&store).await;
    let plan = tool_plan_through(&mut runtime, &backend, &tx, &mut rx, 1).await;
    plan_task_ends(&runtime).await;

    run_tool_install(ToolInstallArgs {
        config: runtime.install_config().expect("the tool runtime installs"),
        backend: backend.clone(),
        entry: runtime
            .tool_entry(&plan.key)
            .expect("the seed lists the key"),
        plan: Box::new(plan),
        writer: Writer::Memory(MemStore::new()),
        box_id: ids::BOX,
        env: fake_env(tmp.path()),
        hardware: fake_hardware(),
        cancel: CancellationToken::new(),
        frames: Frames::new(
            tx.clone(),
            ReplyAddr {
                seq: 2,
                origin: Origin::App,
            },
        ),
    })
    .await;

    let last = sent(&mut rx)
        .into_iter()
        .map(|reply| {
            assert_eq!(reply.seq, 2, "{reply:?}");
            reply.reply
        })
        .rfind(|reply| !matches!(reply, StoreReply::Install(InstallFrame::Progress { .. })))
        .expect("the install ends its stream");
    match last {
        StoreReply::Install(InstallFrame::Failed {
            message,
            manual: None,
        }) => assert!(
            message.contains("box"),
            "the refusal names the row: {message}"
        ),
        other => panic!("an unrecorded re-probe fails the install: {other:?}"),
    }
    assert_eq!(this_box_record(&store).await.tools, before.tools);
}

/// MOD-179 D11 (R1b coverage): while a tool pre-flight holds the claim, an agent's
/// `InstallPlan` is refused with the whole sentence naming the tool that holds it.
#[tokio::test]
async fn an_agent_install_plan_is_refused_while_a_tool_pre_flight_holds_the_claim() {
    // The release read never answers inside this case.
    let fixture = Fixture::start().await;
    fixture.route(
        "/repos/owner/faketool/releases/latest",
        Route {
            status: 200,
            delay: Duration::from_secs(30),
            ..Route::default()
        },
    );
    let tmp = tempfile::tempdir().expect("a temporary box");
    let backend = Backend::memory(tool_store());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware());
    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                1,
                StoreRequest::ToolInstallPlan {
                    key: TOOL_KEY.to_owned(),
                },
            ),
        )
        .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");

    let refused = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                2,
                StoreRequest::InstallPlan {
                    agent_id: AgentId::new(),
                },
            ),
        )
        .await;
    match refused {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "install_plan");
            assert!(
                message.ends_with(&format!(
                    "an install is already running for tool `{TOOL_KEY}`"
                )),
                "the refusal names the tool holding the claim: {message}"
            );
        }
        other => panic!("an agent pre-flight is refused while a tool's runs: {other:?}"),
    }
    runtime.shutdown(Duration::ZERO).await;
}

/// MOD-179 M1 R1b: a registration that finds a tool install holding the claim is deferred,
/// not skipped, and runs — agent probe included — once the install has ended. The install
/// stamps the box with its own probe, so a deferred probe that still decided by the stamp
/// would send nothing; this one reports.
#[cfg(unix)]
#[tokio::test]
async fn a_registration_a_tool_install_defers_runs_after_the_install() {
    let fixture = Fixture::start().await;
    tool_release(
        &fixture,
        Route {
            status: 200,
            body: tool_archive(),
            ..Route::default()
        },
    );
    let tmp = tempfile::tempdir().expect("a temporary box");
    let store = tool_store();
    let backend = Backend::memory(store.clone());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware()).with_registration_probe();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let plan = tool_plan_through(&mut runtime, &backend, &tx, &mut rx, 1).await;
    plan_task_ends(&runtime).await;
    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                2,
                StoreRequest::ToolInstallConfirm {
                    plan: Box::new(plan),
                },
            ),
        )
        .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");

    runtime.on_online(&backend, &tx);
    assert!(
        !runtime.box_probe_running(),
        "the tool install holds the claim"
    );
    loop {
        let reply = next_reply(&mut rx, Duration::from_secs(60)).await;
        assert_eq!(reply.seq, 2, "nothing else answers yet: {:?}", reply.reply);
        match reply.reply {
            StoreReply::Install(InstallFrame::ToolDone(_)) => break,
            StoreReply::Install(InstallFrame::Progress { .. }) => {}
            other => panic!("a tool install answers with progress then done: {other:?}"),
        }
    }
    plan_task_ends(&runtime).await;
    assert!(
        this_box_record(&store).await.row.last_probed_at.is_some(),
        "the install stamped the box"
    );

    // The next request the runtime answers finds the claim free and starts the probe.
    let _ = runtime
        .serve(&backend, &tx, &envelope(3, StoreRequest::InstallCancel))
        .await;
    assert!(
        runtime.box_probe.is_some(),
        "the deferred registration probe starts once the claim is free"
    );
    runtime.finish_background(Duration::from_secs(10)).await;
    let report = the_report(&sent(&mut rx));
    assert_eq!(report.box_failed, None, "{report:?}");
    assert_eq!(
        report.agents_failed, None,
        "the agent probe ran: {report:?}"
    );
}

/// MOD-179 M1 R1b (review low): an `Online` swap after the tool install ended, before any
/// request, keeps the deferred probe's `decide: false`, so the agent probe still runs.
#[cfg(unix)]
#[tokio::test]
async fn a_swap_after_a_tool_install_keeps_the_deferred_registration_undecided() {
    let fixture = Fixture::start().await;
    tool_release(
        &fixture,
        Route {
            status: 200,
            body: tool_archive(),
            ..Route::default()
        },
    );
    let tmp = tempfile::tempdir().expect("a temporary box");
    let store = tool_store();
    let backend = Backend::memory(store.clone());
    let mut runtime = tool_runtime(&fixture, tmp.path(), fake_hardware()).with_registration_probe();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let plan = tool_plan_through(&mut runtime, &backend, &tx, &mut rx, 1).await;
    plan_task_ends(&runtime).await;
    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                2,
                StoreRequest::ToolInstallConfirm {
                    plan: Box::new(plan),
                },
            ),
        )
        .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");

    runtime.on_online(&backend, &tx);
    assert!(
        !runtime.box_probe_running(),
        "the tool install holds the claim"
    );
    loop {
        let reply = next_reply(&mut rx, Duration::from_secs(60)).await;
        assert_eq!(reply.seq, 2, "nothing else answers yet: {:?}", reply.reply);
        match reply.reply {
            StoreReply::Install(InstallFrame::ToolDone(_)) => break,
            StoreReply::Install(InstallFrame::Progress { .. }) => {}
            other => panic!("a tool install answers with progress then done: {other:?}"),
        }
    }
    plan_task_ends(&runtime).await;
    assert!(
        this_box_record(&store).await.row.last_probed_at.is_some(),
        "the install stamped the box"
    );

    // A swap lands before any request: it must not decide over the box the install stamped.
    runtime.on_online(&backend, &tx);
    assert!(
        runtime.box_probe.is_some(),
        "the swap starts the registration probe once the claim is free"
    );
    runtime.finish_background(Duration::from_secs(10)).await;
    let report = the_report(&sent(&mut rx));
    assert_eq!(report.box_failed, None, "{report:?}");
    assert_eq!(
        report.agents_failed, None,
        "the agent probe ran: {report:?}"
    );
}

/// MOD-179 M1 R1b: a registration deferred by a held claim starts when
/// [`finish_background`](AgentRuntime::finish_background) has awaited the holder, and is
/// awaited with it. Not a tool install here, so it still decides by the box's stamp — and
/// the box was never probed.
#[tokio::test]
async fn a_deferred_registration_runs_when_finish_background_frees_the_claim() {
    let tmp = tempfile::tempdir().expect("temp box");
    let store = never_probed().await;
    let backend = Backend::memory(store.clone());
    let mut runtime = box_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    // Not polled yet, so not finished: it holds the claim through `on_online`'s sweep.
    runtime
        .background
        .push(Background::writing(tokio::spawn(async {})));
    runtime.on_online(&backend, &tx);
    assert!(
        !runtime.box_probe_running(),
        "the writing task holds the claim"
    );
    assert!(sent(&mut rx).is_empty(), "a deferred probe says nothing");

    runtime.finish_background(Duration::from_secs(10)).await;
    assert!(this_box_record(&store).await.row.last_probed_at.is_some());
    let report = the_report(&sent(&mut rx));
    assert_eq!(report.box_failed, None, "{report:?}");
}

/// A policy rule answers stages 1–2 of ANA-4 §4.3 without ever reaching the user.
#[tokio::test]
async fn a_policy_rule_answers_a_permission_request_and_records_it() {
    let script = Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::ToolCall(ToolCallEvent {
            tool_call_id: "call-1".to_owned(),
            title: "Read".to_owned(),
            tool_kind: ToolKind::Read,
            input: json!({ "path": "src/main.rs" }),
            locations: Vec::new(),
        })),
        ScriptEvent::ParkPermission(PermissionRequestEvent {
            request_id: PermissionRequestId::new("req-1"),
            tool_call_id: Some("call-1".to_owned()),
            options: vec![PermissionOption {
                id: "allow".to_owned(),
                label: "Allow".to_owned(),
                kind: PermissionOptionKind::AllowOnce,
            }],
        }),
        ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })),
    ]);
    let store = MemStore::demo();
    let agent_id = AgentId::new();
    let mut row = fake_row(agent_id);
    // Every read is allowed, by rule.
    row.settings = json!({
        "cli": { "stream": "fake", "permission_mode": "ask", "extra_args": [] },
        "permission": {
            "default": "ask",
            "rules": [ { "match": { "tool_kind": "read" }, "answer": "allow_once",
                         "reason": "reads are safe" } ],
            "remembered": []
        }
    });
    store.upsert_agent(&row, None).await.expect("the row lands");

    let adapter = Arc::new(FakeAdapter::new());
    adapter.load(script);
    let mut factory = DriverFactory::new();
    factory.register(
        "cli/fake",
        Box::new(FakeBuilder(Arc::clone(&adapter), SpecSlot::default())),
    );
    let backend = Backend::memory(store.clone());
    let mut runtime = AgentRuntime::new(factory).with_grace(Duration::from_millis(0));

    let (step_id, _replies) = run(&mut runtime, &backend, start(agent_id, "read it")).await;

    let log = store
        .step_events(step_id)
        .await
        .expect("the log reads")
        .expect("a log");
    let answer = log
        .iter()
        .find(|row| row.kind == EventKind::PermissionAnswer)
        .expect("the rule answered the request without asking the user");
    assert_eq!(
        answer.payload.get("by").and_then(Value::as_str),
        Some("policy"),
        "a rule's answer is recorded as policy, not as the user's (ANA-9 §4.3)"
    );
    assert_eq!(
        answer.payload.get("option_id").and_then(Value::as_str),
        Some("allow")
    );
}
