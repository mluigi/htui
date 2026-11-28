//! The install pipeline end to end: the throttle, the probe, rollback, cancel and progress.

use super::*;

/// The same, recording whether `watch` still existed **at handshake time**.
///
/// This is how "the previous version is deleted *after* the row was produced" (plan D16(a)) is
/// asserted rather than assumed: retention that ran first would be invisible to an assertion made
/// after `install` returns, because both orders end with the directory gone.
struct WatchingTier2 {
    watch: PathBuf,
    seen: Arc<Mutex<Option<bool>>>,
    inner: DuplexTier2,
}

impl Tier2 for WatchingTier2 {
    fn handshake<'a>(
        &'a self,
        launch: &'a ResolvedLaunch,
        settings: &'a AcpSettings,
        env: &'a ProbeEnv,
    ) -> DriverFuture<'a, Handshake> {
        Box::pin(async move {
            *self.seen.lock().expect("the watcher") = Some(self.watch.exists());
            self.inner.handshake(launch, settings, env).await
        })
    }
}

/// A tier 2 that jams the removal of the promoted tree for a moment, then fails the handshake.
///
/// The stand-in for the Windows behaviour plan D21 names: Defender opens a freshly written `.exe`
/// to scan it, and everything that touches the directory holding it comes back
/// `PermissionDenied` until it lets go. There is no Defender here, so the jam is a `0o555` on
/// `<root>/<id>/` — `remove_dir_all` can empty the version directory but cannot unlink it from a
/// parent it may not write — lifted from a task a moment later.
///
/// It jams once. The rollback is followed by a **second** probe (plan D16(b)), and a seam that
/// re-jammed on that one would be describing a lock that never clears rather than one that does.
#[cfg(unix)]
struct JammingTier2 {
    agent_dir: PathBuf,
    clears_after: Duration,
    jammed: Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(unix)]
impl Tier2 for JammingTier2 {
    fn handshake<'a>(
        &'a self,
        _launch: &'a ResolvedLaunch,
        _settings: &'a AcpSettings,
        _env: &'a ProbeEnv,
    ) -> DriverFuture<'a, Handshake> {
        Box::pin(async move {
            use std::os::unix::fs::PermissionsExt;

            if !self.jammed.swap(true, std::sync::atomic::Ordering::SeqCst) {
                std::fs::set_permissions(&self.agent_dir, std::fs::Permissions::from_mode(0o555))
                    .expect("the jam is applied");
                let dir = self.agent_dir.clone();
                let after = self.clears_after;
                tokio::spawn(async move {
                    tokio::time::sleep(after).await;
                    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755));
                });
            }
            Err(DriverError::Transport(
                "initialize did not answer: jammed".to_owned(),
            ))
        })
    }
}

/// The glob the row declares: the seed shape, with the install root as a token and the version as
/// the one `*`.
fn decoy_glob() -> Value {
    json!({
        "kind": "glob",
        "patterns": [],
        "platform": {
            "linux-x86_64": { "patterns": ["%HTUI_AGENTS_ROOT%/decoy/*/bin/demo-server"] },
        },
    })
}

/// A `.zip` of many small entries: the one case that needs an unpack long enough to be interrupted
/// while it is running.
fn wide_zip_bytes(count: usize, each: usize) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o644);
    writer
        .start_file("bin/demo-server", options)
        .expect("the cmd starts");
    std::io::Write::write_all(&mut writer, b"#!/bin/sh\nexit 0\n").expect("the cmd is written");
    let body = vec![b'x'; each];
    for index in 0..count {
        writer
            .start_file(format!("share/part-{index:04}"), options)
            .expect("the entry starts");
        std::io::Write::write_all(&mut writer, &body).expect("the entry is written");
    }
    writer.finish().expect("the archive closes").into_inner()
}

/// The `resolved.command` of an outcome's row.
fn resolved_command(row: &htui_core::model::AgentBox) -> String {
    ProbeSnapshot::from_row(row)
        .expect("the probe wrote a snapshot")
        .resolved
        .expect("the probe resolved something")
        .command
}

// ---------------------------------------------------------------------------------------------
// T6: the throttle
// ---------------------------------------------------------------------------------------------

/// Plan D18 as a pure decision (hazard H-18): a phase change and a phase's final frame always
/// pass, and nothing else does until `every` has elapsed on the **injected** clock.
///
/// Hand-made instants rather than `#[tokio::test(start_paused = true)]`, because paused time in
/// this file auto-advances past the client timeouts while a socket is not yet readable and every
/// fetch case in the same binary would fail for a reason that has nothing to do with the code.
#[test]
fn the_throttle_passes_a_phase_change_and_a_final_frame_and_otherwise_waits() {
    let base = Instant::now();
    let frame = |phase, done, total| InstallProgress { phase, done, total };
    let mut throttle = Throttle::new(Duration::from_millis(250));

    assert!(
        throttle.admit(frame(InstallPhase::Downloading, 0, Some(100)), base),
        "the first frame of a phase always reaches the cell"
    );
    assert!(
        !throttle.admit(
            frame(InstallPhase::Downloading, 10, Some(100)),
            base + Duration::from_millis(1)
        ),
        "a millisecond later is the flood the 250 ms exists to stop"
    );
    assert!(
        !throttle.admit(
            frame(InstallPhase::Downloading, 20, Some(100)),
            base + Duration::from_millis(249)
        ),
        "and the window is closed right up to its edge"
    );
    assert!(
        throttle.admit(
            frame(InstallPhase::Downloading, 30, Some(100)),
            base + Duration::from_millis(250)
        ),
        "at the edge it opens"
    );
    assert!(
        !throttle.admit(
            frame(InstallPhase::Downloading, 40, Some(100)),
            base + Duration::from_millis(251)
        ),
        "and closes again from the frame that was admitted, not from the phase's start"
    );
    assert!(
        throttle.admit(
            frame(InstallPhase::Downloading, 100, Some(100)),
            base + Duration::from_millis(252)
        ),
        "`done == total` is always admitted: a cell left reading 97% because the last frame fell \
         inside the window is a bug the user reports"
    );
    assert!(
        throttle.admit(
            frame(InstallPhase::Unpacking, 0, None),
            base + Duration::from_millis(253)
        ),
        "a phase change is always admitted: the cell must say what is happening now"
    );
}

// ---------------------------------------------------------------------------------------------
// T6: the pipeline — the row is the probe's, never the installer's
// ---------------------------------------------------------------------------------------------

/// `R-AGT-6`: the outcome's status is the one `probe_agent` wrote, and the installer chose none.
///
/// The row that comes back is the probe's own — its `resolved.command` is the file the archive
/// produced, resolved through the row's glob a second time and not remembered from the unpack.
#[tokio::test]
async fn the_installed_row_is_the_probes_own_and_the_installer_sets_no_status() {
    let rig = Pipeline::ready().await;

    let outcome = rig
        .run(
            &DuplexTier2(fixture_initialize_result()),
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await
        .expect("the install runs");

    let InstallOutcome::Installed {
        row,
        status,
        dir,
        record,
        version,
        removed_versions,
        digest_changed,
    } = outcome
    else {
        panic!("a tree the probe handshakes is installed: {outcome:?}");
    };
    assert_eq!(version, VERSION);
    assert_eq!(dir, rig.plan.install_dir);
    assert_eq!(status, ProbeStatus::Ready);
    assert!(removed_versions.is_empty(), "there was nothing to replace");
    assert!(
        !digest_changed,
        "nothing was recorded for this version before"
    );
    assert!(
        record.published,
        "the entry publishes a digest, so the record says the download was verified"
    );

    let snapshot = ProbeSnapshot::from_row(&row).expect("the probe wrote a snapshot");
    assert_eq!(
        snapshot.status, status,
        "the outcome repeats the row's status; it does not decide one"
    );
    assert_eq!(
        resolved_command(&row),
        dir.join("bin/demo-server").to_string_lossy(),
        "the row names the file the archive produced, found by the row's own glob"
    );
    assert!(row.enabled, "`agent_box_row` derives that from the status");
}

/// The PRD's "installer succeeds into a broken tree" metric: a perfect download into a tree the
/// probe cannot handshake ends `Failed`, and it says so with the child's own words.
///
/// This is plan D16(c) as well — there was no previous version, so the tree stays where it is.
/// Rolling back a finished download because a *sibling* CLI is missing would punish the wrong
/// thing; what the user is owed is the probe's text saying which.
#[tokio::test]
async fn a_clean_download_the_probe_cannot_handshake_ends_failed_with_the_tree_left() {
    let rig = Pipeline::ready().await;

    let outcome = rig
        .run(
            &FailingTier2("initialize did not answer: boom"),
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await
        .expect("the pipeline itself did not fail: the probe did");

    let InstallOutcome::Failed {
        status,
        stderr_tail,
        restored,
        probe,
        version,
        record,
    } = outcome
    else {
        panic!("a tree that does not handshake is not an install: {outcome:?}");
    };
    assert_eq!(status, ProbeStatus::Failed);
    assert_eq!(version, VERSION);
    assert_eq!(record.sha256, rig.plan.sha256.clone().expect("published"));
    assert_eq!(
        stderr_tail,
        Some(vec!["initialize did not answer: boom".to_owned()]),
        "the failure text is the child's, line by line"
    );
    assert_eq!(
        restored, None,
        "there was no previous version, so there is nothing to have put back"
    );
    assert!(
        matches!(&probe, ProbeOutcome::Row(row) if resolved_command(row)
            == rig.plan.install_dir.join("bin/demo-server").to_string_lossy()),
        "the caller writes the probe's row, which describes the tree that is still there: {probe:?}"
    );
    assert_eq!(
        rig.versions().await,
        vec![VERSION.to_owned()],
        "plan D16(c): the tree stays, because the probe found the binary and not the fault"
    );
    assert!(
        rig.staging_entries().is_empty(),
        "and the archive it came from does not stay: {:?}",
        rig.staging_entries()
    );
}

/// Plan D16(b): a previous version comes back, and the row the caller writes describes **it**.
///
/// The second re-probe is the point. Without it the row would still describe the tree that was
/// just deleted, and the Settings tab would offer to start a binary that is no longer on disk.
#[tokio::test]
async fn a_previous_version_comes_back_and_the_row_describes_what_is_left() {
    let rig = Pipeline::ready().await;
    rig.seed_version("1.1.0", SystemTime::now());

    let outcome = rig
        .run(
            &FailingTier2("initialize did not answer: boom"),
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await
        .expect("the pipeline itself did not fail");

    let InstallOutcome::Failed {
        restored, probe, ..
    } = outcome
    else {
        panic!("the new version did not probe usable: {outcome:?}");
    };
    assert_eq!(restored, Some("1.1.0".to_owned()));
    assert_eq!(
        rig.versions().await,
        vec!["1.1.0".to_owned()],
        "1.1.1 is gone and 1.1.0 is back: a failed install never costs the working one"
    );
    let previous = rig
        .layout
        .version_dir(&rig.plan.registry_id, "1.1.0")
        .join("bin/demo-server");
    assert!(
        matches!(&probe, ProbeOutcome::Row(row)
            if resolved_command(row) == previous.to_string_lossy()),
        "the row is the *second* probe's, so it describes 1.1.0: {probe:?}"
    );
    assert!(rig.staging_entries().is_empty(), "and staging is clean");
}

/// Plan D16(a): retention runs **after** the probe has spoken, and the manifest records the
/// install.
#[tokio::test]
async fn a_ready_install_deletes_the_previous_version_after_the_row_was_produced() {
    let rig = Pipeline::ready().await;
    rig.seed_version("1.1.0", SystemTime::now());
    let previous = rig.layout.version_dir(&rig.plan.registry_id, "1.1.0");
    let seen = Arc::new(Mutex::new(None));
    let tier2 = WatchingTier2 {
        watch: previous.clone(),
        seen: Arc::clone(&seen),
        inner: DuplexTier2(fixture_initialize_result()),
    };

    let outcome = rig
        .run(&tier2, &CancellationToken::new(), &mut |_| {})
        .await
        .expect("the install runs");

    let InstallOutcome::Installed {
        removed_versions,
        record,
        ..
    } = outcome
    else {
        panic!("a tree the probe handshakes is installed: {outcome:?}");
    };
    assert_eq!(
        *seen.lock().expect("the watcher"),
        Some(true),
        "the old version is still on disk while the probe runs: deleting first would leave a box \
         with nothing at all if the new tree turned out not to work"
    );
    assert_eq!(removed_versions, vec!["1.1.0".to_owned()]);
    assert!(!previous.exists(), "and afterwards it is gone");
    assert_eq!(rig.versions().await, vec![VERSION.to_owned()]);

    let manifest = Manifest::load(&rig.layout.manifest(&rig.plan.registry_id)).await;
    assert_eq!(
        manifest.installs.get(VERSION),
        Some(&record),
        "the manifest lists the install the outcome reports"
    );
    let consent = manifest
        .consent
        .expect("plan D17: `y` accepted these terms");
    assert_eq!(consent.license.as_deref(), Some("Apache-2.0"));
    assert_eq!(
        consent.license_url.as_deref(),
        Some("https://example.invalid/terms")
    );
    assert_eq!(consent.version, VERSION);
}

/// Plan D16's set-aside, end to end: a re-install of the version that is already there moves the
/// working tree out of the way first, and puts it back when the new one does not probe.
///
/// This is the only path on which `set_aside` and `restore` run inside the pipeline, and the only
/// one where "a failed install never costs the working one" is about the *same* version — the case
/// where a plain rollback would have nothing left to leave behind.
#[tokio::test]
async fn a_same_version_reinstall_that_fails_to_probe_puts_the_working_tree_back() {
    let rig = Pipeline::ready().await;
    rig.seed_version(VERSION, SystemTime::now());
    let marker = rig
        .layout
        .version_dir(&rig.plan.registry_id, VERSION)
        .join("bin/seeded");

    let outcome = rig
        .run(
            &FailingTier2("initialize did not answer: boom"),
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await
        .expect("the pipeline itself did not fail");

    let InstallOutcome::Failed { restored, .. } = outcome else {
        panic!("the new tree did not probe usable: {outcome:?}");
    };
    assert_eq!(restored, Some(VERSION.to_owned()));
    assert_eq!(rig.versions().await, vec![VERSION.to_owned()]);
    assert_eq!(
        std::fs::read_to_string(&marker).expect("the working tree is back"),
        "this tree was here first\n",
        "what is on disk is the tree that was set aside, not the one that failed to probe"
    );
    assert!(
        rig.staging_entries().is_empty(),
        "and the `.previous` copy went with the restore: {:?}",
        rig.staging_entries()
    );
}

/// The other half of the set-aside, which every case above tested only through its failure path:
/// a same-version re-install that **succeeds** leaves nothing in `.staging/`.
///
/// `retain_only` walks `<root>/<id>/` and the set-aside copy is not there, so an install that goes
/// well used to leave a full duplicate of the tree — two gigabytes for the largest published
/// adapter — waiting an hour for a sweep. The disk is the smaller half. The larger one is that the
/// copy outlives the version directory it was made from: install this version twice, install a
/// newer one, and D16(a)'s retention deletes `<id>/<version>/` while the `.previous` is still
/// there. The next sweep finds a `.previous` whose target is absent, reads that as "an abort
/// stranded a working version", and **restores** it at any age — the deleted version back on disk
/// with nothing having asked for it.
#[tokio::test]
async fn a_same_version_reinstall_that_succeeds_leaves_no_copy_in_staging() {
    let rig = Pipeline::ready().await;
    rig.seed_version(VERSION, SystemTime::now());

    let outcome = rig
        .run(
            &DuplexTier2(fixture_initialize_result()),
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await
        .expect("the install runs");

    assert!(
        matches!(outcome, InstallOutcome::Installed { .. }),
        "the tree probes usable: {outcome:?}"
    );
    assert_eq!(rig.versions().await, vec![VERSION.to_owned()]);
    assert!(
        !rig.layout
            .version_dir(&rig.plan.registry_id, VERSION)
            .join("bin/seeded")
            .exists(),
        "and what is on disk is the tree that was just installed"
    );
    assert!(
        rig.staging_entries().is_empty(),
        "a `.previous` that outlives the install it was made for is a duplicate tree today and a \
         resurrected version at the next sweep: {:?}",
        rig.staging_entries()
    );
}

/// The rollback of plan D16(b) does not give up on the first refusal.
///
/// A removal that fails leaves the rollback half done: the promoted tree is still there, the
/// `.previous` beside it is not put back, and `restored` has already told the caller which version
/// the box was left with. That state is worse than a leak — the next sweep sees a `.previous`
/// whose version directory is *occupied*, reads it as "the promote did happen", and deletes the
/// working copy once it is an hour old. So the removal is retried on the promote's own backoff,
/// which is the same refusal seen from the other side.
///
/// Unix only: the jam is a permission bit, and it stands in for the Windows case (plan D21) that
/// cannot be run here.
#[cfg(unix)]
#[tokio::test]
async fn a_rollback_whose_removal_is_refused_retries_before_it_gives_up() {
    let rig = Pipeline::ready().await;
    rig.seed_version(VERSION, SystemTime::now());
    let agent_dir = rig.layout.agent_dir(&rig.plan.registry_id);
    let marker = rig
        .layout
        .version_dir(&rig.plan.registry_id, VERSION)
        .join("bin/seeded");
    let tier2 = JammingTier2 {
        agent_dir: agent_dir.clone(),
        // Inside the second backoff: the first two attempts are refused, the third is not.
        clears_after: Duration::from_millis(250),
        jammed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };

    let outcome = rig
        .run(&tier2, &CancellationToken::new(), &mut |_| {})
        .await
        .expect("the pipeline itself did not fail");

    let InstallOutcome::Failed { restored, .. } = outcome else {
        panic!("the new tree did not probe usable: {outcome:?}");
    };
    assert_eq!(restored, Some(VERSION.to_owned()));
    assert_eq!(
        std::fs::read_to_string(&marker).expect("the working tree is back"),
        "this tree was here first\n",
        "a single attempt leaves the promoted tree in place, so the version that was set aside \
         never comes back and the row's `restored` is a claim about a directory that is not there"
    );
    assert!(
        rig.staging_entries().is_empty(),
        "and the `.previous` went with the restore rather than waiting for a sweep that would \
         delete it: {:?}",
        rig.staging_entries()
    );
}

/// Plan D4 in situ, which is why T3 exists: the version that wins is the one the *name* ranks
/// highest, not the one `unzip` gave the newest mtime.
///
/// A vendor archive preserves its own build times, so a freshly promoted 1.1.1 routinely carries
/// an mtime older than a 1.1.0 that was written months later. Under milestone 5's rule the glob
/// would answer 1.1.0, the post-promote check would refuse a perfectly good install, and the
/// retention would then delete the version the box was actually resolving.
#[tokio::test]
async fn the_reprobe_resolves_the_new_version_although_the_old_one_is_newer_on_disk() {
    let rig = Pipeline::ready().await;
    rig.seed_version(
        "1.1.0",
        SystemTime::now() + Duration::from_secs(48 * 60 * 60),
    );

    let outcome = rig
        .run(
            &DuplexTier2(fixture_initialize_result()),
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await
        .expect("the install runs");

    let InstallOutcome::Installed { row, dir, .. } = outcome else {
        panic!("the post-promote check agreed and the probe handshook: {outcome:?}");
    };
    assert_eq!(
        resolved_command(&row),
        dir.join("bin/demo-server").to_string_lossy(),
        "1.1.1 outranks 1.1.0 by version, whatever the two mtimes say"
    );
}

// ---------------------------------------------------------------------------------------------
// T6: the post-promote check (hazard H-4)
// ---------------------------------------------------------------------------------------------

/// Hazard H-4: the installer wrote a tree the row's own glob does not look at, and says so by
/// naming both paths rather than leaving a gigabyte on disk beside a row that reads `missing`.
///
/// The rollback is D16(b)'s: the promoted tree goes, the previous version is what the box is left
/// with. The check deliberately goes through `resolve_tool` and not `probe_tools` — it asks
/// whether the **glob** sees the file, not what the box would run (hazard H-11).
#[tokio::test]
async fn a_promote_the_rows_glob_cannot_see_is_refused_by_name_and_rolled_back() {
    let body = zip_bytes(&tree());
    let digest = hex_digest(&body);
    let rig = Pipeline::new(decoy_glob(), body, Some(digest), Route::default()).await;
    rig.seed_version("1.1.0", SystemTime::now());

    // Somewhere else entirely: what the row's glob does look at, so the refusal can name it.
    let decoy = rig
        .plan
        .root
        .join("decoy")
        .join("9.9.9")
        .join("bin/demo-server");
    std::fs::create_dir_all(decoy.parent().expect("a parent")).expect("the decoy directory");
    std::fs::write(&decoy, b"not the install").expect("the decoy");

    let error = rig
        .run(
            &FailingTier2("tier 2 must not be reached: the check runs before the probe"),
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await
        .expect_err("a promote the row cannot see is not an outcome, it is a refusal");

    let InstallError::NotWhereTheRowLooks { promoted, resolved } = &error else {
        panic!("unexpected refusal: {error:?}");
    };
    assert_eq!(
        promoted.as_path(),
        rig.plan.install_dir.join("bin/demo-server").as_path(),
        "the message names what was written"
    );
    assert_eq!(
        resolved.as_deref(),
        Some(decoy.as_path()),
        "and what the row's glob answered instead"
    );
    assert_eq!(
        rig.versions().await,
        vec!["1.1.0".to_owned()],
        "rolled back as in D16(b): the promoted tree is gone and the previous one is what is left"
    );
    assert!(rig.staging_entries().is_empty(), "and staging is clean");
}

// ---------------------------------------------------------------------------------------------
// T6: cancellation (hazard H-6)
// ---------------------------------------------------------------------------------------------

/// A token tripped while the body is in flight ends `Cancelled` with nothing to sweep.
///
/// The fixture pauses between the two halves of the body, so the token is tripped while
/// `download` is parked on its `select!` — the arm that makes `x` take effect on a stalled body at
/// once rather than at the next byte.
#[tokio::test]
async fn a_token_tripped_mid_download_ends_cancelled_with_staging_swept() {
    let body = zip_bytes(&tree());
    let digest = hex_digest(&body);
    let rig = Pipeline::new(
        demo_glob(),
        body,
        Some(digest),
        Route {
            chunk_delay: Duration::from_millis(600),
            ..Route::default()
        },
    )
    .await;

    let cancel = CancellationToken::new();
    let tripping = {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            cancel.cancel();
        })
    };
    let error = rig
        .run(
            &FailingTier2("tier 2 must not be reached: the download was cancelled"),
            &cancel,
            &mut |_| {},
        )
        .await
        .expect_err("a tripped token stops the pipeline");
    tripping.await.expect("the canceller");

    assert!(matches!(error, InstallError::Cancelled), "{error:?}");
    assert!(
        rig.staging_entries().is_empty(),
        "a 400 MB partial waiting an hour for the sweep is exactly what `x` is pressed to avoid: \
         {:?}",
        rig.staging_entries()
    );
    assert!(!rig.plan.install_dir.exists(), "nothing was promoted");
    assert_eq!(
        rig.glob_resolves().await,
        None,
        "and the row's glob resolves nothing: an interrupted install is invisible, not merely \
         unlikely to be found"
    );
}

/// The same, tripped while the **unpack** is running: `spawn_blocking` cannot be aborted, so the
/// token is what stops it, and the half-written tree goes with it (blueprint P-3, hazard H-8).
///
/// The trip is driven by the progress stream rather than by a sleep: the first `Unpacking` frame
/// can only be emitted from the poll loop *while the blocking handle is still unfinished*, so
/// cancelling on it lands inside `unpack`'s per-entry check by construction.
#[tokio::test]
async fn a_token_tripped_mid_unpack_ends_cancelled_with_staging_swept() {
    let body = wide_zip_bytes(400, 32 * 1024);
    let digest = hex_digest(&body);
    let rig = Pipeline::new(demo_glob(), body, Some(digest), Route::default()).await;

    let cancel = CancellationToken::new();
    let mut unpacking = 0_u32;
    let error = rig
        .run(
            &FailingTier2("tier 2 must not be reached: the unpack was cancelled"),
            &cancel,
            &mut |frame| {
                if frame.phase == InstallPhase::Unpacking {
                    unpacking += 1;
                    cancel.cancel();
                }
            },
        )
        .await
        .expect_err("a tripped token stops the pipeline");

    assert!(
        unpacking > 0,
        "the poller has to have seen the unpack running, or this case proves nothing"
    );
    assert!(matches!(error, InstallError::Cancelled), "{error:?}");
    assert!(
        rig.staging_entries().is_empty(),
        "the half-written tree goes with it: {:?}",
        rig.staging_entries()
    );
    assert!(!rig.plan.install_dir.exists(), "nothing was promoted");
    assert_eq!(rig.glob_resolves().await, None);
}

// ---------------------------------------------------------------------------------------------
// T6: the override, and the progress stream
// ---------------------------------------------------------------------------------------------

/// Hazard H-11: `HTUI_TOOL_<NAME>` still wins after an install.
///
/// The re-probe goes through `probe_tools`, whose first tier is the **checked** override, so the
/// row records the file the user pinned. The post-promote check does not, on purpose: it asks
/// whether the glob sees what was written, and an override that answered it would let a typo in a
/// seed pattern ship unnoticed behind a variable the user happens to have set.
#[tokio::test]
async fn the_tool_override_still_wins_after_an_install() {
    let mut rig = Pipeline::ready().await;
    let pinned = rig.plan.root.join("elsewhere").join("demo-server");
    std::fs::create_dir_all(pinned.parent().expect("a parent")).expect("the pinned directory");
    std::fs::write(&pinned, b"#!/bin/sh\nexit 0\n").expect("the pinned tool");
    rig.env.vars.insert(
        htui_agent::env_override_key("demo_server"),
        pinned.to_string_lossy().into_owned(),
    );

    let outcome = rig
        .run(
            &DuplexTier2(fixture_initialize_result()),
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await
        .expect("the install runs: the glob still sees what was written");

    let InstallOutcome::Installed { row, dir, .. } = outcome else {
        panic!("the post-promote check used the glob, not the override: {outcome:?}");
    };
    assert!(
        dir.join("bin/demo-server").exists(),
        "the tree was written and promoted"
    );
    assert_eq!(
        resolved_command(&row),
        pinned.to_string_lossy(),
        "and the row records what the box will actually run"
    );
}

/// The frames the sink sees: every phase in order, `done` never going backwards inside one, and
/// each phase ending on a frame the throttle cannot have swallowed.
#[tokio::test]
async fn the_progress_stream_is_ordered_monotonic_and_ends_each_phase() {
    let rig = Pipeline::ready().await;
    let mut frames = Vec::new();

    let outcome = rig
        .run(
            &DuplexTier2(fixture_initialize_result()),
            &CancellationToken::new(),
            &mut |frame| frames.push(frame),
        )
        .await
        .expect("the install runs");
    assert!(
        matches!(outcome, InstallOutcome::Installed { .. }),
        "the frames under test are a successful install's: {outcome:?}"
    );

    let phases: Vec<InstallPhase> = frames.iter().map(|frame| frame.phase).collect();
    let mut order = Vec::new();
    for phase in phases {
        if order.last() != Some(&phase) {
            order.push(phase);
        }
    }
    assert_eq!(
        order,
        vec![
            InstallPhase::Downloading,
            InstallPhase::Verifying,
            InstallPhase::Unpacking,
            InstallPhase::Probing,
        ],
        "each phase is announced once it starts, and never again after the next one has: {frames:?}"
    );
    for pair in frames.windows(2) {
        if pair[0].phase == pair[1].phase {
            assert!(
                pair[1].done >= pair[0].done,
                "a progress bar that goes backwards is a bug report: {frames:?}"
            );
        }
    }
    let download_end = frames
        .iter()
        .rfind(|frame| frame.phase == InstallPhase::Downloading)
        .expect("the download reported something");
    assert_eq!(
        download_end.total,
        Some(download_end.done),
        "the last frame of a phase says so, so the cell is never left reading 97%: {frames:?}"
    );
}
