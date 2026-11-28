//! Installs from an uploaded archive: the root facts a remote plan is built from, and the upload path.

use super::*;

/// A rig whose free space is injected, so two reads of the same root answer the same number and
/// a plan made through the facts can be compared with `plan`'s field by field.
async fn facts_rig() -> (Rig, Installer, ProbeEnv) {
    let rig = Rig::pinned().await;
    let mut config = rig.config.clone();
    config.disk_override = Some(u64::MAX / 8);
    let installer = Installer::new(config.clone()).expect("a client builds");
    let env = boxed(&config, rig.tmp(), "linux-x86_64");
    (rig, installer, env)
}

/// P54: `plan` is `declared` → `RootFacts::read` → `plan_from`, so the facts of a root planned
/// from answer exactly what `plan` answers on that root — an older version on disk, a manifest
/// whose consent covers the terms and a record of the offered version included.
#[tokio::test]
async fn a_plan_from_a_roots_own_facts_equals_the_plan_on_that_root() {
    let (rig, installer, env) = facts_rig().await;
    let root = install_root(&env).expect("the override seeded the root");
    let layout = Layout::new(root.clone());
    std::fs::create_dir_all(layout.version_dir("antigravity-acp", "1.0.0")).expect("an older one");
    let accepted = Utc::now() - TimeDelta::days(3);
    let mut manifest = Manifest {
        consent: Some(Consent {
            license: Some("proprietary".to_owned()),
            license_url: Some("https://antigravity.google/terms".to_owned()),
            accepted_at: accepted,
            version: "1.0.0".to_owned(),
        }),
        ..Manifest::default()
    };
    manifest.installs.insert(
        "1.1.1".to_owned(),
        InstallRecord {
            sha256: "ab".repeat(32),
            published: false,
            archive: "https://example.invalid/old.zip".to_owned(),
            platform: "linux-x86_64".to_owned(),
            installed_at: accepted,
        },
    );
    manifest
        .store(&layout.manifest("antigravity-acp"))
        .await
        .expect("the manifest is written");
    let now = Utc::now();
    let agent = agy_row();

    let planned = plan(&installer, &agent, &env, now)
        .await
        .expect("the pre-flight succeeds");
    let facts = RootFacts::read(&env, "antigravity-acp", installer.config().disk_override)
        .await
        .expect("the root's facts read");
    let from = plan_from(&installer, &agent, &facts, &root, now)
        .await
        .expect("the pre-flight from the facts succeeds");

    assert_eq!(facts.root, root);
    assert_eq!(facts.home, rig.tmp().join("home"));
    assert_eq!(facts.platform, "linux-x86_64");
    assert_eq!(facts.existing_versions, vec!["1.0.0".to_owned()]);
    assert_eq!(facts.manifest, manifest);
    assert_eq!(facts.available_bytes, Some(u64::MAX / 8));
    // Field by field first, so a failure names the field; then the whole value, so a field added
    // later cannot slip past.
    let (left, right) = (&from, &planned);
    assert_eq!(left.agent_id, right.agent_id);
    assert_eq!(left.registry_id, right.registry_id);
    assert_eq!(left.version, right.version);
    assert_eq!(left.platform, right.platform);
    assert_eq!(left.archive_url, right.archive_url);
    assert_eq!(left.content_length, right.content_length);
    assert_eq!(left.root, right.root);
    assert_eq!(left.install_dir, right.install_dir);
    assert_eq!(left.existing_versions, right.existing_versions);
    assert_eq!(left.available_bytes, right.available_bytes);
    assert_eq!(left.need_bytes, right.need_bytes);
    assert_eq!(left.args_differ, right.args_differ);
    assert_eq!(left.consent, right.consent);
    assert!(
        left.consent.is_some(),
        "the manifest's consent covers the terms"
    );
    assert_eq!(left.recorded, right.recorded);
    assert!(
        left.recorded.is_some(),
        "the manifest records the offered version"
    );
    assert_eq!(
        left.registry_cached_age_secs,
        right.registry_cached_age_secs
    );
    assert_eq!(from, planned);
}

/// `RootFacts` is the `Facts` answer of the target verb, so it crosses a process boundary as JSON.
#[tokio::test]
async fn root_facts_round_trip_through_serde() {
    let (_rig, installer, env) = facts_rig().await;
    let facts = RootFacts::read(&env, "antigravity-acp", installer.config().disk_override)
        .await
        .expect("the root's facts read");

    let text = serde_json::to_string(&facts).expect("the facts serialise");
    let back: RootFacts = serde_json::from_str(&text).expect("the facts parse");

    assert_eq!(back, facts);
}

/// No token, no root: `NoRoot`, exactly as `plan` refuses it — and no home is `NoRoot` too,
/// since a target's root is only kept when it is under the home (A11).
#[tokio::test]
async fn root_facts_without_the_token_are_no_root_and_without_a_home_no_home() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let bare = ProbeEnv {
        cwd: tmp.path().join("cwd"),
        platform: "linux-x86_64".to_owned(),
        home: Some(tmp.path().join("home")),
        vars: BTreeMap::new(),
        versions: false,
        version_timeout: Duration::from_secs(1),
    };

    let error = RootFacts::read(&bare, "antigravity-acp", None)
        .await
        .expect_err("no token, no root");
    assert_eq!(
        error,
        PlanError::NoRoot {
            var: INSTALL_ROOT_VAR
        }
    );

    let config = InstallConfig::new("http://127.0.0.1:9", Some(tmp.path().join("agents")));
    let homeless = ProbeEnv {
        home: None,
        ..config.apply_to(bare)
    };
    let error = RootFacts::read(&homeless, "antigravity-acp", None)
        .await
        .expect_err("no home, no facts");
    assert_eq!(error, PlanError::NoHome, "R11: its own wording");
}

/// Facts that name a root elsewhere (a target's): what the remote has on disk decides.
fn remote_facts(rig: &Rig, existing: &[&str], available: Option<u64>) -> RootFacts {
    RootFacts {
        root: rig.tmp().join("remote/agents"),
        home: rig.tmp().join("remote"),
        platform: "linux-x86_64".to_owned(),
        existing_versions: existing.iter().map(|&version| version.to_owned()).collect(),
        manifest: Manifest::default(),
        available_bytes: available,
    }
}

/// Step 3 on the remote's numbers: a version there that outranks the offer is `Outranked`, its
/// path under the remote root; and nothing is read or written under that root on this box.
#[tokio::test]
async fn plan_from_facts_naming_an_outranking_version_is_outranked_there() {
    let rig = Rig::pinned().await;
    let facts = remote_facts(&rig, &["9.9.9"], Some(u64::MAX / 8));
    let cache_root = rig.tmp().join("agents");

    let error = plan_from(&rig.installer, &agy_row(), &facts, &cache_root, Utc::now())
        .await
        .expect_err("a newer version on the remote outranks the offer");

    assert_eq!(
        error,
        PlanError::Outranked {
            installed: "9.9.9".to_owned(),
            offered: "1.1.1".to_owned(),
            path: facts.root.join("antigravity-acp/9.9.9"),
        }
    );
    assert!(
        !facts.root.exists(),
        "the remote root is a path on another machine; this box writes nothing there"
    );
    assert!(
        cache_root.join(".registry").exists(),
        "the registry cache is this box's (A1)"
    );
}

/// Step 6 on the remote's numbers: a small `available_bytes` is `Disk` about the remote root,
/// with no local disk read (this rig injects none, and the tempdir has room to spare).
#[tokio::test]
async fn plan_from_facts_with_little_room_is_disk_about_the_remote_root() {
    let rig = Rig::pinned().await;
    assert_eq!(
        rig.config.disk_override, None,
        "the local disk is not what is asked"
    );
    let facts = remote_facts(&rig, &[], Some(1024));

    let error = plan_from(
        &rig.installer,
        &agy_row(),
        &facts,
        &rig.tmp().join("agents"),
        Utc::now(),
    )
    .await
    .expect_err("the remote's free space is short");

    assert_eq!(
        error,
        PlanError::Disk {
            need: REAL_ARCHIVE_BYTES * 4,
            available: 1024,
            factor: 4,
            root: facts.root.clone(),
        }
    );
}

/// A plan made from remote facts lands everything at the remote root: the directory, the
/// replaced versions, the numbers the consent pane shows.
#[tokio::test]
async fn plan_from_remote_facts_plans_into_the_remote_root() {
    let rig = Rig::pinned().await;
    let facts = remote_facts(&rig, &["1.0.0"], Some(u64::MAX / 8));

    let planned = plan_from(
        &rig.installer,
        &agy_row(),
        &facts,
        &rig.tmp().join("agents"),
        Utc::now(),
    )
    .await
    .expect("the pre-flight from the facts succeeds");

    assert_eq!(planned.root, facts.root);
    assert_eq!(
        planned.install_dir,
        facts.root.join("antigravity-acp/1.1.1")
    );
    assert_eq!(planned.existing_versions, vec!["1.0.0".to_owned()]);
    assert_eq!(planned.available_bytes, Some(u64::MAX / 8));
    assert_eq!(planned.platform, "linux-x86_64");
}

/// The uploaded route's rig: the archive the pipeline would download is already in staging under
/// the upload's nonce, and the fixture server is never asked for it.
struct UploadRig {
    pipeline: Pipeline,
    body: Vec<u8>,
    nonce: String,
}

impl UploadRig {
    /// `published` is the digest the registry entry publishes; the upload carries `body`.
    async fn new(body: Vec<u8>, published: Option<String>) -> Self {
        let pipeline = Pipeline::new(demo_glob(), body.clone(), published, Route::default()).await;
        Self {
            pipeline,
            body,
            nonce: nonce(),
        }
    }

    /// Places `bytes` where the upload script would have put them.
    fn land(&self, bytes: &[u8]) -> PathBuf {
        let at = self.pipeline.layout.staging_archive(
            &self.pipeline.plan.registry_id,
            &self.pipeline.plan.version,
            &self.nonce,
        );
        std::fs::create_dir_all(at.parent().expect("a parent")).expect("the staging directory");
        std::fs::write(&at, bytes).expect("the uploaded archive");
        at
    }

    async fn run(
        &self,
        sha256: &str,
        tier2: &dyn Tier2,
        cancel: &CancellationToken,
        progress: &mut (dyn FnMut(InstallProgress) + Send),
    ) -> Result<InstallOutcome, InstallError> {
        let rig = &self.pipeline;
        let ctx = ProbeContext {
            env: rig.env.clone(),
            now: Utc::now(),
        };
        install_uploaded(
            &rig.installer,
            InstallJob {
                plan: &rig.plan,
                agent: &rig.agent,
                box_id: rig.box_id,
                existing: None,
                ctx: &ctx,
                tier2,
            },
            Uploaded {
                nonce: &self.nonce,
                sha256,
            },
            progress,
            cancel,
        )
        .await
    }
}

/// P56: an archive already in staging is verified, unpacked, promoted, probed and recorded, with
/// no download at all: no `Downloading` frame is ever sent.
#[tokio::test]
async fn an_uploaded_archive_is_promoted_probed_and_recorded() {
    let body = zip_bytes(&tree());
    let digest = hex_digest(&body);
    let rig = UploadRig::new(body, Some(digest.clone())).await;
    rig.land(&rig.body);

    let mut frames = Vec::new();
    let outcome = rig
        .run(
            &digest,
            &DuplexTier2(fixture_initialize_result()),
            &CancellationToken::new(),
            &mut |frame| frames.push(frame),
        )
        .await
        .expect("the install runs");

    let InstallOutcome::Installed {
        status,
        dir,
        record,
        ..
    } = outcome
    else {
        panic!("a tree the probe handshakes is installed: {outcome:?}");
    };
    let pipeline = &rig.pipeline;
    assert_eq!(status, ProbeStatus::Ready);
    assert_eq!(dir, pipeline.plan.install_dir);
    assert_eq!(record.sha256, digest);
    assert!(record.published, "the published digest was checked");
    let manifest = Manifest::load(&pipeline.layout.manifest(&pipeline.plan.registry_id)).await;
    assert_eq!(manifest.installs.get(VERSION), Some(&record));
    assert!(manifest.consent.is_some(), "y accepted the terms");
    assert!(
        pipeline.staging_entries().is_empty(),
        "{:?}",
        pipeline.staging_entries()
    );
    assert!(
        frames
            .iter()
            .all(|frame| frame.phase != InstallPhase::Downloading),
        "nothing was downloaded: {frames:?}"
    );
    assert_eq!(
        pipeline.glob_resolves().await,
        Some(dir.join("bin/demo-server"))
    );
}

/// A short upload (a killed client, a `mv` that still promoted it) does not hash to what this box
/// sent: refused with nothing unpacked and the staging entry gone.
#[tokio::test]
async fn an_uploaded_archive_that_does_not_hash_to_the_sent_digest_is_refused() {
    let body = zip_bytes(&tree());
    let digest = hex_digest(&body);
    let rig = UploadRig::new(body, Some(digest.clone())).await;
    rig.land(&rig.body[..rig.body.len() / 2]);

    let error = rig
        .run(
            &digest,
            &FailingTier2("tier 2 must not be reached: the upload is corrupt"),
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await
        .expect_err("a corrupt upload is refused");

    assert!(
        matches!(&error, InstallError::UploadCorrupt { sent, .. } if *sent == digest),
        "{error:?}"
    );
    let pipeline = &rig.pipeline;
    assert!(!pipeline.plan.install_dir.exists(), "nothing was promoted");
    assert!(
        pipeline.staging_entries().is_empty(),
        "nothing was unpacked and the upload is gone: {:?}",
        pipeline.staging_entries()
    );
}

/// The upload arrived whole, but the registry publishes another digest: `DigestMismatch`, as a
/// download would be.
#[tokio::test]
async fn an_uploaded_archive_the_published_digest_refuses_is_a_digest_mismatch() {
    let body = zip_bytes(&tree());
    let digest = hex_digest(&body);
    let rig = UploadRig::new(body, Some("0".repeat(64))).await;
    rig.land(&rig.body);

    let error = rig
        .run(
            &digest,
            &FailingTier2("tier 2 must not be reached: the digest does not match"),
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await
        .expect_err("a mismatch is refused");

    assert!(
        matches!(&error, InstallError::DigestMismatch { expected, computed }
            if *expected == "0".repeat(64) && *computed == digest),
        "{error:?}"
    );
    let pipeline = &rig.pipeline;
    assert!(!pipeline.plan.install_dir.exists());
    assert!(
        pipeline.staging_entries().is_empty(),
        "{:?}",
        pipeline.staging_entries()
    );
}

/// Cancelled before the unpack: nothing promoted, nothing left in staging, the upload included.
#[tokio::test]
async fn an_uploaded_install_cancelled_before_the_unpack_leaves_nothing() {
    let body = zip_bytes(&tree());
    let digest = hex_digest(&body);
    let rig = UploadRig::new(body, Some(digest.clone())).await;
    rig.land(&rig.body);
    let cancel = CancellationToken::new();
    cancel.cancel();

    let error = rig
        .run(
            &digest,
            &FailingTier2("tier 2 must not be reached: the install was cancelled"),
            &cancel,
            &mut |_| {},
        )
        .await
        .expect_err("a tripped token stops the pipeline");

    assert!(matches!(error, InstallError::Cancelled), "{error:?}");
    let pipeline = &rig.pipeline;
    assert!(!pipeline.plan.install_dir.exists());
    assert!(
        pipeline.staging_entries().is_empty(),
        "{:?}",
        pipeline.staging_entries()
    );
    assert_eq!(pipeline.glob_resolves().await, None);
}

/// The nonce comes off the wire: one that is not `layout::nonce`'s shape could name a path outside
/// `.staging/`, so it is refused before anything is read or removed.
#[tokio::test]
async fn an_upload_whose_nonce_is_not_a_nonce_is_refused_before_anything() {
    let body = zip_bytes(&tree());
    let digest = hex_digest(&body);
    let mut rig = UploadRig::new(body, Some(digest.clone())).await;
    let decoy = rig.land(&rig.body);
    rig.nonce = "../../escape".to_owned();

    let error = rig
        .run(
            &digest,
            &FailingTier2("tier 2 must not be reached: the nonce is refused"),
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await
        .expect_err("a path in the nonce is refused");

    assert!(
        matches!(error, InstallError::PlanChanged { .. }),
        "{error:?}"
    );
    assert!(decoy.exists(), "nothing was touched");
    assert!(!rig.pipeline.plan.install_dir.exists());
}

/// P56: the upload's phase reads `uploading` in the progress cell.
#[test]
fn the_uploading_phase_displays_uploading() {
    assert_eq!(InstallPhase::Uploading.to_string(), "uploading");
    assert_eq!(
        serde_json::to_value(InstallPhase::Uploading).expect("the phase serialises"),
        json!("uploading")
    );
}
