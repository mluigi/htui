//! The install layout: promote, sweep, the manifest and consent.

use super::*;

// ---------------------------------------------------------------------------------------------
// T5: the layout — staging, the set-aside, promotion and the sweep
// ---------------------------------------------------------------------------------------------

/// Plan D16: a same-version re-install moves the working directory out of the glob's reach
/// **before** the rename, so the promote never lands on top of something.
///
/// Both halves matter. Moving it aside is what makes the promote a plain `rename` on every
/// platform (hazard H-20: Windows refuses a rename onto an existing directory outright), and
/// keeping the old tree afterwards is what plan D3's "a failed install never costs the working
/// one" is made of — the rollback of D16(b) has something to put back.
#[tokio::test]
async fn a_same_version_reinstall_sets_the_old_directory_aside_before_promoting() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let layout = Layout::new(rooted(&tmp));

    let working = layout.version_dir(ID, VERSION);
    tokio::fs::create_dir_all(&working)
        .await
        .expect("the working version exists");
    tokio::fs::write(working.join("which"), b"old")
        .await
        .expect("the marker is written");

    let nonce = nonce();
    let staged = layout.staging_tree(ID, VERSION, &nonce);
    tokio::fs::create_dir_all(&staged)
        .await
        .expect("the staged tree exists");
    tokio::fs::write(staged.join("which"), b"new")
        .await
        .expect("the marker is written");

    let aside = layout
        .set_aside(ID, VERSION, &nonce)
        .await
        .expect("the set-aside succeeds")
        .expect("there was a version to set aside");

    assert_eq!(aside, layout.staging_previous(ID, VERSION, &nonce));
    assert!(
        !working.exists(),
        "the old tree is out of the glob's reach before the new one lands"
    );
    assert_eq!(
        tokio::fs::read_to_string(aside.join("which"))
            .await
            .unwrap(),
        "old"
    );

    let promoted = layout
        .promote(&staged, ID, VERSION)
        .await
        .expect("the promote succeeds");

    assert_eq!(promoted, working);
    assert_eq!(
        tokio::fs::read_to_string(promoted.join("which"))
            .await
            .unwrap(),
        "new"
    );
    assert!(
        aside.exists(),
        "the previous tree survives the promote: D16(b) has to be able to put it back"
    );
}

/// Hazard H-20: `promote` asserts the target is absent and names it when it is not.
///
/// On unix a `rename` onto a non-empty directory fails with `ENOTEMPTY` and onto an empty one
/// silently replaces it; on Windows it fails outright. One check in front of the call is what
/// makes the three behave the same and the message say which directory is in the way.
#[tokio::test]
async fn a_promote_onto_an_occupied_target_is_refused_by_name() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let layout = Layout::new(rooted(&tmp));
    let nonce = nonce();
    let staged = layout.staging_tree(ID, VERSION, &nonce);
    tokio::fs::create_dir_all(&staged).await.expect("staged");
    tokio::fs::create_dir_all(layout.version_dir(ID, VERSION))
        .await
        .expect("the target is occupied");

    let error = layout
        .promote(&staged, ID, VERSION)
        .await
        .expect_err("set_aside runs first, so an occupied target is a bug, not a case");

    assert!(
        error
            .to_string()
            .contains(&layout.version_dir(ID, VERSION).display().to_string()),
        "the message has to name the directory in the way: {error}"
    );
    assert!(
        staged.exists(),
        "the staged tree is untouched by the refusal"
    );
}

/// Hazard H-7 / blueprint P-10: the sweep **restores** a set-aside version whose own directory is
/// gone, rather than deleting it.
///
/// This is the failure the `.previous` suffix exists for. `AgentRuntime::shutdown` aborts the
/// install task, and an abort between the set-aside and the promote leaves the *working* version
/// sitting in `.staging/`. A sweep that only deleted by age would then destroy the very tree plan
/// D3 promises a failed install never costs. So: target absent means the promote never happened
/// and the tree comes back — immediately, whatever its age — and target present means the promote
/// did happen and the copy is dead weight the age rule may collect.
#[tokio::test]
async fn the_sweep_restores_a_set_aside_version_an_abort_left_behind() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let layout = Layout::new(rooted(&tmp));

    let orphan_nonce = nonce();
    let orphan = layout.staging_previous(ID, VERSION, &orphan_nonce);
    tokio::fs::create_dir_all(&orphan)
        .await
        .expect("the orphan");
    tokio::fs::write(orphan.join("which"), b"working")
        .await
        .expect("the marker is written");
    // The agent directory exists — the abort took the version out of it, not the whole id.
    tokio::fs::create_dir_all(layout.agent_dir(ID))
        .await
        .expect("the agent directory");

    let report = layout
        .sweep(STAGING_MAX_AGE, SystemTime::now())
        .await
        .expect("the sweep succeeds");

    assert_eq!(report.restored, vec![layout.version_dir(ID, VERSION)]);
    assert!(report.removed.is_empty(), "{report:?}");
    assert_eq!(
        tokio::fs::read_to_string(layout.version_dir(ID, VERSION).join("which"))
            .await
            .expect("the working version is back"),
        "working",
        "an aborted install must cost nothing, so the tree it set aside comes back whole"
    );
    assert!(!orphan.exists());

    // The other half: a `.previous` whose version directory is *there* was superseded by a
    // promote that succeeded, so once it is old it is residue like any other.
    let done_nonce = nonce();
    let done = layout.staging_previous(ID, VERSION, &done_nonce);
    tokio::fs::create_dir_all(&done).await.expect("the copy");
    let later = SystemTime::now() + Duration::from_secs(2 * 60 * 60);
    let report = layout
        .sweep(STAGING_MAX_AGE, later)
        .await
        .expect("the sweep succeeds");
    assert_eq!(report.removed, vec![done.clone()]);
    assert!(!done.exists());
    assert!(
        layout.version_dir(ID, VERSION).exists(),
        "and the promoted version it was a copy of is not touched"
    );
}

/// Plan D16: every install begins by sweeping `.staging/` entries older than an hour — and only
/// those. A download that is running in another process is minutes old, not hours.
#[tokio::test]
async fn the_sweep_removes_residue_older_than_an_hour_and_nothing_younger() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let layout = Layout::new(rooted(&tmp));
    let nonce = nonce();
    let archive = layout.staging_archive(ID, VERSION, &nonce);
    let tree = layout.staging_tree(ID, VERSION, &nonce);
    tokio::fs::create_dir_all(&tree).await.expect("the tree");
    tokio::fs::write(&archive, b"partial")
        .await
        .expect("the partial download");

    let report = layout
        .sweep(STAGING_MAX_AGE, SystemTime::now())
        .await
        .expect("the sweep succeeds");
    assert_eq!(
        report,
        htui_agent::install::layout::SweepReport::default(),
        "a running install's own staging entries are minutes old; sweeping them would be the \
         installer deleting its own work"
    );
    assert!(archive.exists() && tree.exists());

    let later = SystemTime::now() + Duration::from_secs(2 * 60 * 60);
    let mut report = layout.sweep(STAGING_MAX_AGE, later).await.expect("swept");
    report.removed.sort();
    let mut expected = vec![archive.clone(), tree.clone()];
    expected.sort();
    assert_eq!(report.removed, expected);
    assert!(!archive.exists() && !tree.exists());
    assert!(
        layout.staging().exists(),
        "the staging directory itself stays: the next install writes into it"
    );
}

/// The version directories under one id, with `manifest.json` — a file, not a version — excluded.
///
/// An absent root answers "none" rather than failing, because the pre-flight of the first-ever
/// install on a box runs before anything has created it.
#[tokio::test]
async fn existing_versions_lists_directories_and_ignores_the_manifest() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let layout = Layout::new(rooted(&tmp));
    assert!(layout.existing_versions(ID).await.is_empty());

    for version in ["1.1.0", "1.1.1"] {
        tokio::fs::create_dir_all(layout.version_dir(ID, version))
            .await
            .expect("a version directory");
    }
    tokio::fs::write(layout.manifest(ID), b"{}")
        .await
        .expect("the manifest");

    assert_eq!(
        layout.existing_versions(ID).await,
        vec!["1.1.0".to_owned(), "1.1.1".to_owned()]
    );

    let removed = layout
        .retain_only(ID, "1.1.1")
        .await
        .expect("the retention succeeds");
    assert_eq!(removed, vec!["1.1.0".to_owned()]);
    assert_eq!(layout.existing_versions(ID).await, vec!["1.1.1".to_owned()]);
    assert!(
        layout.manifest(ID).exists(),
        "retention deletes versions, never the record of them (plan D17)"
    );
}

// ---------------------------------------------------------------------------------------------
// T5: the manifest
// ---------------------------------------------------------------------------------------------

/// Plan D17: the manifest is written the way `identity::store` writes `box.toml` — into a
/// uniquely named temporary and then renamed over the target.
///
/// The property under test is that a reader never sees a half-written file: the directory holds
/// `manifest.json` and nothing else when the write returns, whatever was there before.
#[tokio::test]
async fn the_manifest_is_written_through_a_temporary_and_a_rename() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let layout = Layout::new(rooted(&tmp));
    let path = layout.manifest(ID);

    assert_eq!(
        Manifest::load(&path).await,
        Manifest::default(),
        "an absent manifest is an empty one: the first install must not need a file to exist"
    );

    let mut manifest = Manifest::default();
    manifest.installs.insert(
        VERSION.to_owned(),
        InstallRecord {
            sha256: "0".repeat(64),
            published: false,
            archive: "http://127.0.0.1/archive.zip".to_owned(),
            platform: "linux-x86_64".to_owned(),
            installed_at: Utc::now(),
        },
    );
    manifest
        .store(&path)
        .await
        .expect("the manifest is written under a root that did not exist yet");

    assert_eq!(
        Manifest::load(&path).await,
        manifest,
        "what was written is what is read back"
    );
    let mut names = Vec::new();
    let mut entries = tokio::fs::read_dir(layout.agent_dir(ID))
        .await
        .expect("the id directory");
    while let Some(entry) = entries.next_entry().await.expect("an entry") {
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    assert_eq!(
        names,
        vec!["manifest.json".to_owned()],
        "a temporary left behind is a file the next reader has to know to ignore: {names:?}"
    );

    // And a second write replaces it whole rather than appending to it.
    manifest.consent = Some(Consent {
        license: Some("proprietary".to_owned()),
        license_url: Some("https://example.invalid/terms".to_owned()),
        accepted_at: Utc::now(),
        version: VERSION.to_owned(),
    });
    manifest.store(&path).await.expect("the second write");
    assert_eq!(Manifest::load(&path).await, manifest);
}

/// Plan D17: consent covers one `(license, license_url)` pair and no other.
///
/// Both halves have to match. A licence that stayed `proprietary` while the terms it points at
/// moved is *new terms*, and asking again is the cheap side of that mistake — the expensive side
/// is a box that accepted one document and installed under another.
#[test]
fn consent_stops_covering_the_terms_when_the_license_url_moves() {
    let mut manifest = Manifest::default();
    assert!(
        !manifest.consent_covers(Some("proprietary"), Some("https://example.invalid/terms")),
        "nothing recorded covers nothing"
    );

    manifest.consent = Some(Consent {
        license: Some("proprietary".to_owned()),
        license_url: Some("https://example.invalid/terms".to_owned()),
        accepted_at: Utc::now(),
        version: VERSION.to_owned(),
    });

    assert!(manifest.consent_covers(Some("proprietary"), Some("https://example.invalid/terms")));
    assert!(
        !manifest.consent_covers(
            Some("proprietary"),
            Some("https://example.invalid/terms-v2")
        ),
        "the same licence id at a different URL is a different document"
    );
    assert!(
        !manifest.consent_covers(Some("Apache-2.0"), Some("https://example.invalid/terms")),
        "and a different licence id at the same URL is a different licence"
    );
    assert!(!manifest.consent_covers(None, None));
}

/// A hand-edited manifest that does not parse must not block an install: the worst an empty one
/// costs is asking for consent that was already given once.
#[tokio::test]
async fn a_manifest_that_does_not_parse_reads_as_an_empty_one() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let layout = Layout::new(rooted(&tmp));
    let path = layout.manifest(ID);
    tokio::fs::create_dir_all(layout.agent_dir(ID))
        .await
        .expect("the id directory");
    tokio::fs::write(&path, b"{ not json at all")
        .await
        .expect("the damaged manifest");

    assert_eq!(Manifest::load(&path).await, Manifest::default());
}
