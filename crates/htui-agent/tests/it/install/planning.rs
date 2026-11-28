//! The registry plan: coordinates, pre-flight requests, cache, disk and consent lines.

use super::*;

// ---------------------------------------------------------------------------------------------
// The document
// ---------------------------------------------------------------------------------------------

/// The pinned registry parses into the reader's own types, with the two shapes the pre-flight has
/// to tell apart: an entry that publishes no digest and one that publishes one per platform.
#[test]
fn the_pinned_registry_parses_into_both_published_shapes() {
    let document: htui_agent::RegistryDocument =
        serde_json::from_value(pinned_registry()).expect("the pinned registry parses");
    assert_eq!(document.version, "1.0.0");

    let first = document.agent("antigravity-acp").expect("the first entry");
    assert_eq!(first.version, "1.1.1");
    assert_eq!(first.license.as_deref(), Some("proprietary"));
    assert_eq!(first.distribution.binary.len(), 5);
    assert!(
        first
            .distribution
            .binary
            .values()
            .all(|entry| entry.sha256.is_none()),
        "this entry publishes no digest on any platform, which is the wording D13 has a sentence \
         for"
    );

    let second = document.agent("amp-acp").expect("the second entry");
    assert_eq!(second.license.as_deref(), Some("Apache-2.0"));
    assert_eq!(second.distribution.binary.len(), 5);
    assert!(
        second
            .distribution
            .binary
            .values()
            .all(|entry| entry.sha256.is_some()),
        "this entry publishes a digest on every platform"
    );
}

// ---------------------------------------------------------------------------------------------
// The plan
// ---------------------------------------------------------------------------------------------

/// The pre-flight answers every coordinate the consent text needs, from the document alone.
#[tokio::test]
async fn a_plan_answers_every_coordinate_for_this_platform() {
    let rig = Rig::pinned().await;
    let env = boxed(&rig.config, rig.tmp(), "linux-x86_64");

    let plan = plan(&rig.installer, &agy_row(), &env, Utc::now())
        .await
        .expect("the pre-flight succeeds");

    assert_eq!(plan.registry_id, "antigravity-acp");
    assert_eq!(plan.registry_name, "Google Antigravity");
    assert_eq!(plan.version, "1.1.1");
    assert_eq!(plan.platform, "linux-x86_64");
    assert_eq!(plan.archive_url, rig.fixture.url("/archive.zip"));
    assert_eq!(plan.format, ArchiveFormat::Zip);
    assert_eq!(plan.cmd, "./agy_acp_server.par");
    assert_eq!(plan.args, vec!["--uid=".to_owned()]);
    assert_eq!(plan.license.as_deref(), Some("proprietary"));
    assert_eq!(
        plan.license_url.as_deref(),
        Some("https://antigravity.google/terms")
    );
    assert_eq!(plan.sha256, None);
    assert_eq!(plan.content_length, Some(REAL_ARCHIVE_BYTES));
    assert_eq!(plan.need_bytes, Some(REAL_ARCHIVE_BYTES * 4));
    // D11's free space, from the filesystem the temporary root sits on (T5 wired `fs4` here). The
    // root itself does not exist yet — this is a first install — so the number comes from the
    // nearest ancestor that does, and the plan exists at all only because it is above the need.
    assert!(
        plan.available_bytes
            .is_some_and(|free| free >= plan.need_bytes.unwrap_or_default()),
        "the pre-flight asks the filesystem itself: {:?} free against {:?} needed",
        plan.available_bytes,
        plan.need_bytes
    );
    assert!(!plan.args_differ, "the seed row copies the registry's args");
    assert!(plan.existing_versions.is_empty());
    assert_eq!(
        plan.install_dir,
        rig.tmp().join("agents/antigravity-acp/1.1.1")
    );
    assert_eq!(plan.registry_cached_age_secs, None);
}

/// The same code, a different entry: a `.tar.gz`, a published digest, no per-platform arguments.
/// Nothing in `install/` was told which of the two it was reading.
#[tokio::test]
async fn a_second_entry_plans_with_a_published_digest_and_a_tarball() {
    let rig = Rig::new(pinned_registry(), "/archive.tar.gz", 36_091_565).await;
    let env = boxed(&rig.config, rig.tmp(), "linux-x86_64");

    let plan = plan(&rig.installer, &amp_row(), &env, Utc::now())
        .await
        .expect("the pre-flight succeeds");

    assert_eq!(plan.registry_id, "amp-acp");
    assert_eq!(plan.format, ArchiveFormat::TarGz);
    assert_eq!(plan.cmd, "./amp-acp");
    assert!(plan.args.is_empty());
    assert_eq!(plan.license.as_deref(), Some("Apache-2.0"));
    assert_eq!(
        plan.sha256.as_deref(),
        Some("afaa50a152eb86a8ff21e354ded63fe2d21b730859692e3a60b2c4c9ef23df31")
    );
    assert_eq!(plan.content_length, Some(36_091_565));
    assert_eq!(
        plan.digest_sentence(),
        "sha256 published: verified before unpacking"
    );
}

/// A platform the entry does not publish for is a first-class answer, not a parse failure.
#[tokio::test]
async fn a_platform_the_entry_lacks_is_not_available_here() {
    let rig = Rig::pinned().await;
    let env = boxed(&rig.config, rig.tmp(), "darwin-x86_64");

    let error = plan(&rig.installer, &agy_row(), &env, Utc::now())
        .await
        .expect_err("this entry publishes nothing for that platform");

    assert!(
        matches!(&error, PlanError::NotAvailable { id, version, platform }
            if id == "antigravity-acp" && version == "1.1.1" && platform == "darwin-x86_64"),
        "unexpected refusal: {error:?}"
    );
}

/// An archive shape the unpacker does not know is refused **before** the `HEAD` — the whole point
/// of ordering the checks by what they cost.
#[tokio::test]
async fn an_unsupported_archive_is_refused_before_any_head() {
    let rig = Rig::new(pinned_registry(), "/archive.7z", 10).await;
    let env = boxed(&rig.config, rig.tmp(), "linux-x86_64");

    let error = plan(&rig.installer, &agy_row(), &env, Utc::now())
        .await
        .expect_err("a .7z is not installable from this entry");

    assert!(
        matches!(&error, PlanError::Unsupported { url } if url.ends_with(".7z")),
        "unexpected refusal: {error:?}"
    );
    assert_eq!(
        rig.fixture.lines(),
        vec!["GET /registry.json".to_owned()],
        "the refusal must come before the server is asked about the archive at all"
    );
}

/// Plan D13, pinned: one registry `GET`, one archive `HEAD`, and nothing else before consent.
#[tokio::test]
async fn the_pre_flight_issues_one_get_and_one_head_and_nothing_else() {
    let rig = Rig::pinned().await;
    let env = boxed(&rig.config, rig.tmp(), "linux-x86_64");

    plan(&rig.installer, &agy_row(), &env, Utc::now())
        .await
        .expect("the pre-flight succeeds");

    assert_eq!(
        rig.fixture.lines(),
        vec![
            "GET /registry.json".to_owned(),
            "HEAD /archive.zip".to_owned(),
        ],
        "`R-AGT-10` says nothing is fetched before the user is told; a body request here — even a \
         speculative range — is exactly what this assertion exists to catch"
    );
}

// ---------------------------------------------------------------------------------------------
// The cache
// ---------------------------------------------------------------------------------------------

/// Inside the CDN's own `max-age`, a second pre-flight asks the registry nothing.
#[tokio::test]
async fn a_second_plan_within_max_age_issues_no_registry_request() {
    let rig = Rig::pinned().await;
    let env = boxed(&rig.config, rig.tmp(), "linux-x86_64");
    let now = Utc::now();

    plan(&rig.installer, &agy_row(), &env, now)
        .await
        .expect("the first pre-flight succeeds");
    let plan = plan(
        &rig.installer,
        &agy_row(),
        &env,
        now + TimeDelta::seconds(10),
    )
    .await
    .expect("the second pre-flight succeeds");

    assert_eq!(
        rig.fixture.lines(),
        vec![
            "GET /registry.json".to_owned(),
            "HEAD /archive.zip".to_owned(),
            "HEAD /archive.zip".to_owned(),
        ],
        "56 KB re-fetched on every `i` is the waste the cache exists to avoid"
    );
    assert_eq!(
        plan.registry_cached_age_secs, None,
        "a document the CDN still calls current is not `cached` in the consent text"
    );
}

/// Past `max-age`, the request is conditional and a `304` keeps the cached body.
#[tokio::test]
async fn past_max_age_a_conditional_get_answered_304_keeps_the_cache() {
    let rig = Rig::pinned().await;
    let env = boxed(&rig.config, rig.tmp(), "linux-x86_64");
    let now = Utc::now();

    plan(&rig.installer, &agy_row(), &env, now)
        .await
        .expect("the first pre-flight succeeds");
    let plan = plan(
        &rig.installer,
        &agy_row(),
        &env,
        now + TimeDelta::seconds(301),
    )
    .await
    .expect("the second pre-flight succeeds from the cache the 304 confirmed");

    let recorded = rig.fixture.recorded();
    let conditional = recorded
        .iter()
        .filter(|seen| seen.line == "GET /registry.json")
        .collect::<Vec<_>>();
    assert_eq!(
        conditional.len(),
        2,
        "the stale document is re-validated once"
    );
    assert_eq!(conditional[0].if_none_match, None);
    assert_eq!(
        conditional[1].if_none_match.as_deref(),
        Some("\"v1\""),
        "the second read offers the ETag the first one was given"
    );
    assert_eq!(plan.version, "1.1.1");
    assert_eq!(plan.registry_cached_age_secs, None);
}

/// A registry that cannot be reached, with a warm cache, plans anyway and says how old the
/// document is — plan D12's "tell them, do not stop them".
#[tokio::test]
async fn a_registry_failure_with_a_warm_cache_plans_and_states_the_age() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let fixture = Fixture::start().await;
    let document = with_archive(
        pinned_registry(),
        "antigravity-acp",
        "linux-x86_64",
        &fixture.url("/archive.zip"),
    );
    // `max-age=0`: the cached copy is warm but never current, so the second read always asks.
    fixture.route("/registry.json", registry_route(&document, 0, "\"v1\""));
    fixture.route("/archive.zip", archive_route(REAL_ARCHIVE_BYTES));

    let root = tmp.path().join("agents");
    let live = InstallConfig::new(fixture.base(), Some(root.clone()));
    let now = Utc::now();
    plan(
        &Installer::new(live.clone()).expect("a client builds"),
        &agy_row(),
        &boxed(&live, tmp.path(), "linux-x86_64"),
        now,
    )
    .await
    .expect("the first pre-flight warms the cache");

    // The same root, a registry base nothing answers on. The archive `HEAD` still works, so the
    // only thing that failed is the document read.
    let dead = InstallConfig::new(format!("http://{}", Fixture::refused().await), Some(root));
    let plan = plan(
        &Installer::new(dead.clone()).expect("a client builds"),
        &agy_row(),
        &boxed(&dead, tmp.path(), "linux-x86_64"),
        now + TimeDelta::seconds(10),
    )
    .await
    .expect("a warm cache is a plan");

    assert_eq!(plan.version, "1.1.1");
    assert_eq!(plan.registry_cached_age_secs, Some(10));
    assert!(
        plan.consent_lines()
            .iter()
            .any(|line| line.starts_with("registry cached ")),
        "the consent text has to say the document is not today's: {:?}",
        plan.consent_lines()
    );
}

// ---------------------------------------------------------------------------------------------
// Degrading
// ---------------------------------------------------------------------------------------------

/// A `HEAD` that never answers costs the size and nothing else: the plan still exists, and the
/// consent text says the size is unknown rather than claiming zero.
#[tokio::test]
async fn a_head_that_stalls_leaves_the_size_unknown_and_still_plans() {
    let rig = Rig::pinned().await;
    rig.fixture.route(
        "/archive.zip",
        Route {
            delay: Duration::from_secs(30),
            ..archive_route(REAL_ARCHIVE_BYTES)
        },
    );
    // The registry `GET` on loopback takes microseconds; the stall does not.
    let mut config = rig.config.clone();
    config.registry_timeout = Duration::from_millis(400);
    let installer = Installer::new(config.clone()).expect("a client builds");
    let env = boxed(&config, rig.tmp(), "linux-x86_64");

    let plan = plan(&installer, &agy_row(), &env, Utc::now())
        .await
        .expect("an unanswerable HEAD is not a reason to refuse the install");

    assert_eq!(plan.content_length, None);
    assert_eq!(plan.need_bytes, None);
    assert!(
        plan.consent_lines()
            .iter()
            .any(|line| line.contains("size unknown")),
        "{:?}",
        plan.consent_lines()
    );
}

/// No network and no cache is plan D20's path: a refusal that carries the steps to do it by hand,
/// every word of them derived from the row and the helpers.
#[tokio::test]
async fn no_network_and_no_cache_answers_with_derived_manual_steps() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let config = InstallConfig::new(
        format!("http://{}", Fixture::refused().await),
        Some(tmp.path().join("agents")),
    );
    let installer = Installer::new(config.clone()).expect("a client builds");
    let env = boxed(&config, tmp.path(), "linux-x86_64");

    let error = plan(&installer, &agy_row(), &env, Utc::now())
        .await
        .expect_err("nothing to read and nothing cached");

    let PlanError::Network { manual, .. } = error else {
        panic!("a refused connection with no cache is the no-network path, not {error:?}");
    };
    assert_eq!(
        manual.registry_url,
        format!("{}/registry.json", config.registry_base)
    );
    assert_eq!(manual.id, "antigravity-acp");
    assert_eq!(manual.platform, "linux-x86_64");
    assert_eq!(manual.version, None);
    assert_eq!(
        manual.unpack_into,
        tmp.path().join("agents/antigravity-acp/<version>")
    );
    assert_eq!(manual.override_key, "HTUI_TOOL_AGY_ACP_SERVER");
    let lines = manual.lines();
    assert!(
        lines.iter().any(|line| line.contains(&manual.registry_url))
            && lines.iter().any(|line| line.contains("antigravity-acp"))
            && lines.iter().any(|line| line.contains("linux-x86_64"))
            && lines
                .iter()
                .any(|line| line.contains("HTUI_TOOL_AGY_ACP_SERVER")),
        "the fallback has to be usable on its own: {lines:?}"
    );
}

/// D11's arithmetic, refused before consent, with both numbers in the message.
#[tokio::test]
async fn free_space_below_four_times_the_archive_is_refused() {
    let rig = Rig::new(pinned_registry(), "/archive.zip", 1000).await;
    let mut config = rig.config.clone();
    config.disk_override = Some(1);
    let installer = Installer::new(config.clone()).expect("a client builds");
    let env = boxed(&config, rig.tmp(), "linux-x86_64");

    let error = plan(&installer, &agy_row(), &env, Utc::now())
        .await
        .expect_err("one byte free is not four thousand");

    assert!(
        matches!(
            &error,
            PlanError::Disk {
                need: 4000,
                available: 1,
                factor: 4,
                ..
            }
        ),
        "unexpected refusal: {error:?}"
    );
    assert!(
        error.to_string().contains("4000") && error.to_string().contains("1 available"),
        "the user is owed both numbers: {error}"
    );
}

/// The consent pane's disk line states the factor the plan was actually built with.
///
/// `need_bytes` comes from `config.headroom_factor` and the line used to print the
/// `DISK_HEADROOM_FACTOR` constant beside it, so a box configured with anything else was shown two
/// numbers that do not multiply out — the pane quietly misdescribing the arithmetic an install was
/// just allowed or refused on.
#[tokio::test]
async fn the_disk_line_states_the_factor_the_plan_was_built_with() {
    let rig = Rig::new(pinned_registry(), "/archive.zip", 1000).await;
    let mut config = rig.config.clone();
    config.headroom_factor = 2;
    config.disk_override = Some(1_000_000);
    let installer = Installer::new(config.clone()).expect("a client builds");
    let env = boxed(&config, rig.tmp(), "linux-x86_64");

    let plan = plan(&installer, &agy_row(), &env, Utc::now())
        .await
        .expect("two thousand bytes fit in a million");

    assert_eq!(
        plan.need_bytes,
        Some(2000),
        "2 × the archive, as configured"
    );
    let line = plan
        .consent_lines()
        .into_iter()
        .find(|line| line.starts_with("disk    "))
        .expect("the pane states the disk");
    assert!(
        line.contains("2× the archive"),
        "the factor in the sentence is the factor in the sum: {line}"
    );
}

/// A registry document larger than this client will hold is refused rather than read.
///
/// The document is fetched from a public CDN into a `Vec` before anything parses it, so its size
/// is whatever answers the request unless a number says otherwise. What the user gets instead is
/// plan D20's derived manual steps, which is what every other way of not having a document gets.
#[tokio::test]
async fn a_registry_document_larger_than_the_client_will_hold_is_refused() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let fixture = Fixture::start().await;
    // Valid JSON and a valid document — the refusal has to be about the size and not about a body
    // that would have failed to parse anyway.
    let mut document = with_archive(
        pinned_registry(),
        "antigravity-acp",
        "linux-x86_64",
        &fixture.url("/archive.zip"),
    );
    document["agents"][0]["name"] = json!("x".repeat(5 * 1024 * 1024));
    fixture.route("/registry.json", registry_route(&document, 300, "\"v1\""));
    fixture.route("/archive.zip", archive_route(1000));
    let config = InstallConfig::new(fixture.base(), Some(tmp.path().join("agents")));
    let installer = Installer::new(config.clone()).expect("a client builds");
    let env = boxed(&config, tmp.path(), "linux-x86_64");

    let error = plan(&installer, &agy_row(), &env, Utc::now())
        .await
        .expect_err("five megabytes is not the registry document");

    let PlanError::Network { message, manual } = &error else {
        panic!("a document that will not be read is a fetch that did not happen: {error:?}");
    };
    assert!(
        message.contains("more than"),
        "the message says what was refused: {message}"
    );
    assert!(
        manual.lines().iter().any(|line| line.contains("registry")),
        "and the user is left with the steps for doing it by hand"
    );
    assert_eq!(
        fixture.lines(),
        vec!["GET /registry.json".to_owned()],
        "the archive is never asked about: there is no entry to ask for"
    );
}

/// A row that declares no source says so, without touching the network.
#[tokio::test]
async fn a_row_that_declares_no_source_is_refused_by_name() {
    let rig = Rig::pinned().await;
    let env = boxed(&rig.config, rig.tmp(), "linux-x86_64");
    let row = row("node-served", json!({}), None);

    let error = plan(&rig.installer, &row, &env, Utc::now())
        .await
        .expect_err("a NodePackage-served adapter cannot be installed from the app");

    assert!(
        matches!(&error, PlanError::NoSource { agent } if agent == "node-served"),
        "unexpected refusal: {error:?}"
    );
    assert!(
        rig.fixture.lines().is_empty(),
        "nothing to ask the registry"
    );
}

// ---------------------------------------------------------------------------------------------
// The two fact-check amendments
// ---------------------------------------------------------------------------------------------

/// A client builds — which it only does because `install/http.rs` installs the `ring` provider
/// first (plan D9 as amended, hazard H-1).
///
/// `reqwest`'s `rustls-no-provider` feature does **not** infer the single provider the build
/// enabled: with the call removed, `Client::builder().build()` panics with *"No rustls crypto
/// provider is configured. When using the `rustls-no-provider` feature you must install a crypto
/// provider before building a Client"*. That panic is not asserted here — catching it across a
/// `Once` would need `catch_unwind` and would poison the guard for every other case in this
/// binary — but this test is what turns its return into a red suite rather than a panic under the
/// user's first `i`.
#[test]
fn a_client_builds_after_the_provider_is_installed() {
    Installer::new(InstallConfig::default()).expect("the ring provider is installed first");
    Installer::new(InstallConfig::default()).expect("and installing it twice is not an error");
}

/// The archive's size comes from the `content-length` **header**, never from the response body
/// (hazard H-2).
///
/// Both halves of the trap are here: the header parser on its own, and a real `HEAD` through the
/// fixture whose declared size is 682 MB and whose body is empty. `Response::content_length()`
/// would answer `Some(0)` for that exchange, every consent pane would read "0 bytes", and D11's
/// disk check would never refuse anything.
#[tokio::test]
async fn the_size_comes_from_the_header_and_not_from_the_body() {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_LENGTH, HeaderValue::from_static("681969407"));
    assert_eq!(content_length_header(&headers), Some(REAL_ARCHIVE_BYTES));
    assert_eq!(content_length_header(&HeaderMap::new()), None);

    let rig = Rig::pinned().await;
    let env = boxed(&rig.config, rig.tmp(), "linux-x86_64");
    let plan = plan(&rig.installer, &agy_row(), &env, Utc::now())
        .await
        .expect("the pre-flight succeeds");

    assert_eq!(plan.content_length, Some(REAL_ARCHIVE_BYTES));
    assert_eq!(
        rig.fixture.lines().last().map(String::as_str),
        Some("HEAD /archive.zip"),
        "the size came from a HEAD, whose body is empty by definition"
    );
}

// ---------------------------------------------------------------------------------------------
// The consent text
// ---------------------------------------------------------------------------------------------

/// The consent pane's wording, composed here so the Settings section composes nothing (plan D13).
#[tokio::test]
async fn the_consent_lines_state_the_terms_the_digest_and_the_disk() {
    let rig = Rig::pinned().await;
    let env = boxed(&rig.config, rig.tmp(), "linux-x86_64");
    let plan = plan(&rig.installer, &agy_row(), &env, Utc::now())
        .await
        .expect("the pre-flight succeeds");

    let lines = plan.consent_lines();
    assert_eq!(
        lines[0],
        "install Google Antigravity 1.1.1 for agy (linux-x86_64)"
    );
    assert!(lines[1].starts_with("from    http://"), "{:?}", lines[1]);
    assert!(lines[1].ends_with(" — 650.4 MB"), "{:?}", lines[1]);
    assert_eq!(lines[2], format!("into    {}", plan.install_dir.display()));
    assert_eq!(
        lines[3],
        "licence proprietary — https://antigravity.google/terms — y accepts these terms"
    );
    assert_eq!(
        lines[4],
        "digest  none published: htui cannot verify this download and will record what it receives"
    );
    assert!(lines[5].starts_with("disk    "), "{:?}", lines[5]);
    assert_eq!(lines[6], "existing none");
}
