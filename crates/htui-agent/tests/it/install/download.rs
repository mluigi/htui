//! The download: streaming into staging, the digest, cancel and the promoted tree.

use super::*;

/// A row pointing at that entry through the tool that glob is declared under.
fn demo_row() -> Agent {
    row(
        "demo",
        json!({ "demo_server": demo_glob() }),
        Some(json!({ "source": "acp_registry", "id": ID, "tool": "demo_server" })),
    )
}

/// A fixture server serving one archive in full, and the plan that names it.
struct Fetched {
    _tmp: tempfile::TempDir,
    installer: Installer,
    plan: htui_agent::InstallPlan,
    layout: Layout,
    env: ProbeEnv,
}

impl Fetched {
    /// The rig: `path` serves `body`, the entry publishes `sha256`, and the pre-flight has run.
    async fn new(path: &str, body: Vec<u8>, sha256: Option<&str>) -> Self {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        let fixture = Fixture::start().await;
        let document = one_entry_registry(&fixture.url(path), CMD, sha256);
        fixture.route("/registry.json", registry_route(&document, 300, "\"v1\""));
        fixture.route(
            path,
            Route {
                status: 200,
                body,
                ..Route::default()
            },
        );
        let config = InstallConfig::new(fixture.base(), Some(rooted(&tmp)));
        let installer = Installer::new(config.clone()).expect("a client builds");
        let env = boxed(&config, tmp.path(), "linux-x86_64");
        let plan = plan(&installer, &demo_row(), &env, Utc::now())
            .await
            .expect("the pre-flight succeeds");
        let layout = Layout::new(plan.root.clone());
        Self {
            _tmp: tmp,
            installer,
            plan,
            layout,
            env,
        }
    }

    /// The staging archive path this rig's install would use.
    fn archive_at(&self, nonce: &str) -> PathBuf {
        self.layout
            .staging_archive(&self.plan.registry_id, &self.plan.version, nonce)
    }

    /// The staging tree path this rig's install would use.
    fn tree_at(&self, nonce: &str) -> PathBuf {
        self.layout
            .staging_tree(&self.plan.registry_id, &self.plan.version, nonce)
    }

    /// The download, with every frame recorded.
    async fn download(
        &self,
        into: &Path,
    ) -> (
        Result<htui_agent::install::fetch::Downloaded, InstallError>,
        Vec<InstallProgress>,
    ) {
        let mut frames = Vec::new();
        let outcome = htui_agent::install::fetch::download(
            &self.installer,
            &self.plan,
            into,
            &mut Throttle::new(Duration::ZERO),
            &mut |frame| frames.push(frame),
            &CancellationToken::new(),
        )
        .await;
        (outcome, frames)
    }
}

/// The archive streams into `.staging/<id>-<version>-<nonce>.archive`, the progress adds up to the
/// size the `HEAD` declared, and the digest is `sha2`'s over the same bytes.
///
/// Where it lands is half the point (hazard H-3): `.staging/` is a sibling of `<id>/`, so a body
/// that stops half way is a file no glob can reach, and the file name carries a nonce so two runs
/// can never write the same one.
#[tokio::test]
async fn an_archive_streams_into_staging_with_progress_and_a_digest_over_the_same_bytes() {
    let body = zip_bytes(&tree());
    let rig = Fetched::new("/archive.zip", body.clone(), None).await;
    let into = rig.archive_at(&nonce());

    let (downloaded, frames) = rig.download(&into).await;
    let downloaded = downloaded.expect("the archive downloads");

    assert_eq!(downloaded.path, into);
    assert!(
        into.starts_with(rig.layout.staging()),
        "a body in flight lives where no glob walks"
    );
    assert_eq!(downloaded.bytes, body.len() as u64);
    assert_eq!(
        tokio::fs::read(&into).await.expect("the file is there"),
        body,
        "what was written is what was served"
    );
    assert_eq!(
        downloaded.sha256,
        hex_digest(&body),
        "the digest is computed as the bytes go past, not by reading the file back"
    );

    assert!(!frames.is_empty(), "a download reports its progress");
    assert!(
        frames
            .iter()
            .all(|frame| frame.phase == InstallPhase::Downloading),
        "{frames:?}"
    );
    assert!(
        frames.windows(2).all(|pair| pair[1].done >= pair[0].done),
        "a progress bar that goes backwards is a bug report: {frames:?}"
    );
    let last = frames.last().expect("a final frame");
    assert_eq!(last.done, body.len() as u64);
    assert_eq!(
        last.total,
        Some(body.len() as u64),
        "the denominator is the `content-length` the pre-flight already showed the user"
    );
    assert_eq!(
        rig.plan.content_length,
        Some(body.len() as u64),
        "and it is the same number the consent pane said"
    );
}

/// Plan D2: a published digest that does not match stops the install **before** anything is
/// unpacked.
///
/// The archive stays on disk for the sweep to collect; what must not exist is a tree. Verifying
/// after unpacking would mean deleting an attacker's files rather than never writing them.
#[tokio::test]
async fn a_published_digest_that_does_not_match_stops_before_anything_is_unpacked() {
    let body = zip_bytes(&tree());
    let wrong = "f".repeat(64);
    let rig = Fetched::new("/archive.zip", body.clone(), Some(&wrong)).await;
    let nonce = nonce();
    let into = rig.archive_at(&nonce);

    let (downloaded, _) = rig.download(&into).await;
    let downloaded = downloaded.expect("the archive downloads");

    let error =
        htui_agent::install::fetch::verify_digest(rig.plan.sha256.as_deref(), &downloaded.sha256)
            .expect_err("the published digest is not this archive's");

    assert!(
        matches!(&error, InstallError::DigestMismatch { expected, computed }
            if expected.as_str() == wrong && computed == &downloaded.sha256),
        "unexpected refusal: {error:?}"
    );
    assert!(
        error.to_string().contains("nothing was unpacked"),
        "the user is owed the fact that no file was written: {error}"
    );
    assert!(
        !rig.tree_at(&nonce).exists(),
        "and no file was written: the verify runs between the download and the unpack"
    );
}

/// Plan D2 and D17: eight of the registry's entries publish no digest, so `htui` records the one
/// it computed and says out loud that it is not a verification.
#[tokio::test]
async fn an_entry_with_no_published_digest_records_what_was_received() {
    let body = zip_bytes(&tree());
    let rig = Fetched::new("/archive.zip", body.clone(), None).await;
    let into = rig.archive_at(&nonce());
    let (downloaded, _) = rig.download(&into).await;
    let downloaded = downloaded.expect("the archive downloads");

    let published =
        htui_agent::install::fetch::verify_digest(rig.plan.sha256.as_deref(), &downloaded.sha256)
            .expect("an unpublished digest cannot mismatch");
    assert!(!published);

    let mut manifest = Manifest::default();
    manifest.installs.insert(
        rig.plan.version.clone(),
        InstallRecord {
            sha256: downloaded.sha256.clone(),
            published,
            archive: rig.plan.archive_url.clone(),
            platform: rig.plan.platform.clone(),
            installed_at: Utc::now(),
        },
    );
    let path = rig.layout.manifest(&rig.plan.registry_id);
    manifest
        .store(&path)
        .await
        .expect("the manifest is written");

    let record = Manifest::load(&path)
        .await
        .installs
        .remove(VERSION)
        .expect("the version is recorded");
    assert_eq!(record.sha256, hex_digest(&body));
    assert!(
        !record.published,
        "recording a computed digest as published would turn `htui cannot verify this` into a \
         claim that it did"
    );
}

/// A cancelled download leaves no partial file behind (hazard H-6).
///
/// A 400 MB `.archive` sitting in staging until the next sweep is exactly the residue `x` is
/// pressed to avoid.
#[tokio::test]
async fn a_cancelled_download_removes_its_own_partial_file() {
    let rig = Fetched::new("/archive.zip", zip_bytes(&tree()), None).await;
    let into = rig.archive_at(&nonce());
    let cancel = CancellationToken::new();
    cancel.cancel();

    let error = htui_agent::install::fetch::download(
        &rig.installer,
        &rig.plan,
        &into,
        &mut Throttle::new(Duration::ZERO),
        &mut |_| {},
        &cancel,
    )
    .await
    .expect_err("a tripped token stops the download");

    assert!(matches!(error, InstallError::Cancelled), "{error:?}");
    assert!(!into.exists(), "the partial file goes with it");
}

/// The sequence T6 will wrap in one call, run here by hand: download, verify, unpack, make the
/// `cmd` executable **in staging**, promote.
///
/// Three properties at once. The promoted directory holds the **whole** tree, because an adapter
/// that ships data beside its binary needs the data. The `cmd` is executable although the archive
/// said `0644` (hazard H-5), and it was made so before the rename, so the promoted tree is never
/// unrunnable for an instant. And the row's own glob — the same one the probe uses — now resolves
/// exactly the file that was written, which is plan D5's agreement and what T6's post-promote
/// check will assert against.
#[tokio::test]
async fn the_promoted_tree_is_whole_executable_and_where_the_row_looks() {
    let body = zip_bytes(&tree());
    let rig = Fetched::new("/archive.zip", body.clone(), Some(&hex_digest(&body))).await;
    let nonce = nonce();

    let (downloaded, _) = rig.download(&rig.archive_at(&nonce)).await;
    let downloaded = downloaded.expect("the archive downloads");
    assert!(
        htui_agent::install::fetch::verify_digest(rig.plan.sha256.as_deref(), &downloaded.sha256)
            .expect("the digests agree"),
        "this entry publishes one, so the record says so"
    );

    let tree = rig.tree_at(&nonce);
    htui_agent::install::archive::unpack(
        &downloaded.path,
        &tree,
        rig.plan.format,
        &CancellationToken::new(),
        &std::sync::atomic::AtomicU64::new(0),
    )
    .expect("the archive unpacks");
    htui_agent::install::archive::make_executable(&tree.join("bin/demo-server"))
        .expect("the cmd is made executable in staging");

    let promoted = rig
        .layout
        .promote(&tree, &rig.plan.registry_id, &rig.plan.version)
        .await
        .expect("the promote succeeds");

    assert_eq!(promoted, rig.plan.install_dir);
    assert_eq!(
        walk_relative(&promoted),
        vec!["bin/demo-server".to_owned(), "share/notice.txt".to_owned()],
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(promoted.join("bin/demo-server"))
                .expect("the cmd")
                .permissions()
                .mode()
                & 0o777,
            0o755,
            "`which` refuses a 0644 file even by absolute path, so the bit is not optional"
        );
    }

    let resolved = resolve_tool(
        &serde_json::from_value(demo_glob()).expect("the glob parses"),
        &rig.env,
    )
    .await
    .expect("the resolver runs")
    .expect("the row's glob finds what was installed");
    assert_eq!(resolved.path, promoted.join("bin/demo-server"));
}

/// Hazard H-3, stated as the failure it prevents: an install killed between the unpack and the
/// promote leaves residue in `.staging/` and **nothing the row's glob can resolve**.
///
/// This is the metric the PRD writes as "an interrupted install leaves nothing behind that the
/// probe would resolve". It holds by layout rather than by cleanup: `.staging/` is a sibling of
/// `<id>/`, and the seed pattern's literal root ends at `<id>`, so a half-finished tree is not
/// merely unlikely to be walked — it is outside the walk.
#[tokio::test]
async fn a_kill_between_unpack_and_promote_leaves_nothing_the_glob_resolves() {
    let rig = Fetched::new("/archive.zip", zip_bytes(&tree()), None).await;
    let nonce = nonce();
    let (downloaded, _) = rig.download(&rig.archive_at(&nonce)).await;
    let downloaded = downloaded.expect("the archive downloads");
    let tree = rig.tree_at(&nonce);
    htui_agent::install::archive::unpack(
        &downloaded.path,
        &tree,
        rig.plan.format,
        &CancellationToken::new(),
        &std::sync::atomic::AtomicU64::new(0),
    )
    .expect("the archive unpacks");

    // The kill: the future that would have promoted is dropped before it reaches the rename. A
    // zero timeout is the drop — `AgentRuntime::shutdown`'s `abort()` is the same thing at the
    // same place.
    let killed = tokio::time::timeout(Duration::ZERO, async {
        tokio::time::sleep(Duration::from_secs(30)).await;
        rig.layout
            .promote(&tree, &rig.plan.registry_id, &rig.plan.version)
            .await
    })
    .await;
    assert!(killed.is_err(), "the promote never ran");

    assert!(
        !rig.plan.install_dir.exists(),
        "the version directory was never created"
    );
    assert!(
        tree.exists(),
        "the residue is in staging, for the next sweep"
    );
    assert!(
        downloaded.path.exists(),
        "and so is the archive it came from"
    );

    let resolved = resolve_tool(
        &serde_json::from_value(demo_glob()).expect("the glob parses"),
        &rig.env,
    )
    .await
    .expect("the resolver runs");
    assert_eq!(
        resolved.map(|found| found.path),
        None,
        "a half-done install must be invisible to the probe, not merely unlikely to be found"
    );
}

/// Hazard H-16 at the other end: a registry entry whose `cmd` climbs out of the tree is refused at
/// pre-flight, before consent and before a byte is fetched.
#[tokio::test]
async fn an_entry_whose_cmd_climbs_out_of_the_tree_is_refused_before_consent() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let fixture = Fixture::start().await;
    let document = one_entry_registry(&fixture.url("/archive.zip"), "./sub/../x", None);
    fixture.route("/registry.json", registry_route(&document, 300, "\"v1\""));
    let config = InstallConfig::new(fixture.base(), Some(rooted(&tmp)));
    let installer = Installer::new(config.clone()).expect("a client builds");
    let env = boxed(&config, tmp.path(), "linux-x86_64");

    let error = plan(&installer, &demo_row(), &env, Utc::now())
        .await
        .expect_err("a cmd that leaves the version directory is not installable");

    assert!(
        matches!(&error, PlanError::BadCmd { cmd } if cmd == "./sub/../x"),
        "unexpected refusal: {error:?}"
    );
    assert_eq!(
        fixture.lines(),
        vec!["GET /registry.json".to_owned()],
        "and it costs one document read, not a download"
    );
}
