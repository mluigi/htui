//! MOD-130 M1: targets, probes, remote boxes and containers, create and edit, child boxes.

use super::*;
use crate::model::{EnrolWorkerRequest, EnrolledWorker, EnrolmentTokenId, NewEnrolmentToken};
use crate::store::{ServerStore, WorkerStore};

// ---- MOD-130 M1: execution targets ---------------------------------------------------------------

/// MOD-130 M1 (D2, P2, P10, blueprint B8): every store answers exactly one built-in target, the
/// `local` one of [`seed::LOCAL_TARGET_ID`], with no box, an empty locator and no retirement; it
/// is `ready` with no box at all. Postgres stamps its row with the migration's `now()` and
/// `MemStore` with the epoch, so the timestamps are the one thing not compared. An unknown id is
/// `NotFound` on `target`.
pub(super) async fn the_local_target_is_seeded<S: WriteStore>(store: &S) {
    const CASE: &str = "the_local_target_is_seeded";
    let targets = store.targets().await.expect(CASE);
    assert_eq!(
        targets.len(),
        1,
        "{CASE}: one built-in target, got {targets:?}"
    );
    let local = &targets[0];
    let untimed = |row: &Target| Target {
        created_at: DateTime::UNIX_EPOCH,
        updated_at: DateTime::UNIX_EPOCH,
        ..row.clone()
    };
    assert_eq!(
        untimed(local),
        seed::local_target(DateTime::UNIX_EPOCH),
        "{CASE}: the seeded row is seed::local_target's"
    );
    assert_eq!(local.id, seed::LOCAL_TARGET_ID, "{CASE}");
    assert_eq!(local.name, seed::LOCAL_TARGET_NAME, "{CASE}");
    assert_eq!(local.kind, TargetKind::Local, "{CASE}");
    assert_eq!(local.locator, json!({}), "{CASE}");
    assert_eq!(local.box_id, None, "{CASE}");
    assert_eq!(local.retired_at, None, "{CASE}");
    assert_eq!(
        local.status(None, None),
        TargetStatus::Ready,
        "{CASE}: local is ready with no box"
    );
    assert_eq!(
        &store.target(seed::LOCAL_TARGET_ID).await.expect(CASE),
        local,
        "{CASE}: target() answers the row targets() lists"
    );
    let unknown = TargetId::new();
    match store.target(unknown).await {
        Err(StoreError::NotFound { entity, id }) => {
            assert_eq!((entity, id), ("target", unknown.to_string()), "{CASE}");
        }
        other => panic!("{CASE}: an unknown target is NotFound, got {other:?}"),
    }
}

/// A `docker` target named `name` bound to a fresh container under the fixture box (MOD-44 M1).
pub(super) async fn bound_docker_target<S: WriteStore>(
    store: &S,
    case: &str,
    name: &str,
) -> (Target, BoxId) {
    let target = store
        .create_target(new_target(name, TargetKind::Docker, json!({})))
        .await
        .expect(case);
    let child = BoxId::new();
    let attached = store
        .attach_child_box(NewChildBox {
            id: child,
            parent: ids::BOX,
            hostname: format!("{name} box"),
            target: target.id,
        })
        .await
        .expect(case);
    (attached.target, child)
}

/// An image digest the `CHECK` admits: `sha256:` and the sha256 hex of `seed`.
pub(super) fn image_digest_of(seed: &str) -> String {
    format!("sha256:{}", crate::prompt::digest::sha256_hex(seed))
}

/// A `Probed` target probe of `target`'s box `child` at `at` (MOD-44 M1, P12).
pub(super) fn probed(
    target: TargetId,
    child: BoxId,
    at: DateTime<Utc>,
    tools: Vec<ProbedTool>,
    spec: &str,
) -> TargetProbe {
    TargetProbe {
        target,
        at,
        by: ids::BOX,
        outcome: TargetProbeOutcome::Probed {
            child: box_probe(child, at, tools, spec),
            os_family: OsFamily::Linux,
            arch: format!("arch-{spec}"),
            image_digest: Some(image_digest_of(spec)),
        },
    }
}

/// A `Failed` target probe of `target` at `at` (MOD-44 M1, P12).
pub(super) fn failed(target: TargetId, at: DateTime<Utc>, error: &str) -> TargetProbe {
    TargetProbe {
        target,
        at,
        by: ids::BOX,
        outcome: TargetProbeOutcome::Failed {
            error: error.to_owned(),
        },
    }
}

/// The record of `id` among this user's boxes.
pub(super) async fn box_record<S: WriteStore>(store: &S, case: &str, id: BoxId) -> BoxRecord {
    store
        .boxes()
        .await
        .expect(case)
        .into_iter()
        .find(|record| record.row.id == id)
        .unwrap_or_else(|| panic!("{case}: box {id} is one of this user's"))
}

/// MOD-44 M1 P12: a `Probed` fills the bound child box (`os_family` from `NULL` to `linux`,
/// `arch`, the probe columns, tags and tools) and the target (`probed_at`, no `probe_error`,
/// `image_digest`), answers the target as stored, and leaves the parent machine untouched. A
/// second probe replaces the `box_tool` set, never merges it. With the host's `docker` tag the
/// target derives `Ready` when docker runs.
pub(super) async fn record_target_probe_fills_the_child_box_and_the_target<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "record_target_probe_fills_the_child_box_and_the_target";
    let mut host_probe = box_probe(ids::BOX, probe_clock(0), Vec::new(), "host");
    host_probe.probed_tags = vec!["docker".to_owned()];
    store.record_box_probe(&host_probe).await.expect(CASE);
    let (target, child) = bound_docker_target(store, CASE, "probed docker").await;
    let host = box_record(store, CASE, ids::BOX).await;
    let fresh = box_record(store, CASE, child).await;
    assert_eq!(
        fresh.row.os_family, None,
        "{CASE}: a child has no OS before its first probe"
    );

    let (at1, at2) = (probe_clock(10), probe_clock(20));
    let first = probed(
        target.id,
        child,
        at1,
        vec![probed_tool("a", "1.0"), probed_tool("b", "2.0")],
        "one",
    );
    let written = store.record_target_probe(&first).await.expect(CASE);
    assert_eq!(
        (
            written.probed_at,
            written.probe_error.as_deref(),
            written.image_digest.as_deref(),
        ),
        (Some(at1), None, Some(image_digest_of("one").as_str())),
        "{CASE}: the target holds the probe's instant and digest and no error"
    );
    assert!(
        written.updated_at > target.updated_at,
        "{CASE}: updated_at moves, as the BEFORE UPDATE trigger moves it"
    );
    assert_eq!(
        Target {
            probed_at: None,
            probed_by: None,
            image_digest: None,
            updated_at: target.updated_at,
            ..written.clone()
        },
        target,
        "{CASE}: a probe writes probed_at, probed_by, probe_error, image_digest and updated_at \
         only"
    );
    assert_eq!(
        written.probed_by,
        Some(ids::BOX),
        "{CASE}: probed_by is the box that ran the probe (MOD-131 M1, P9)"
    );
    assert_eq!(
        store.target(target.id).await.expect(CASE),
        written,
        "{CASE}: the answer is the target as stored"
    );

    let second = probed(
        target.id,
        child,
        at2,
        vec![probed_tool("b", "2.1"), probed_tool("c", "3.0")],
        "two",
    );
    let written = store.record_target_probe(&second).await.expect(CASE);
    let TargetProbeOutcome::Probed { child: want, .. } = &second.outcome else {
        unreachable!("{CASE}: built as Probed")
    };
    let record = box_record(store, CASE, child).await;
    let row = &record.row;
    assert_eq!(
        (row.os_family, row.arch.as_str()),
        (Some(OsFamily::Linux), "arch-two"),
        "{CASE}: os_family and arch are the probe's"
    );
    assert_eq!(
        (
            row.os_version.as_str(),
            row.cpu.as_str(),
            row.ram_mb,
            row.gpu_present,
            row.gpu_vendor.as_deref(),
            &row.probed_tags,
            row.htui_version.as_str(),
            row.last_probed_at,
        ),
        (
            want.os_version.as_str(),
            want.cpu.as_str(),
            want.ram_mb,
            want.gpu_present,
            want.gpu_vendor.as_deref(),
            &want.probed_tags,
            want.htui_version.as_str(),
            Some(at2),
        ),
        "{CASE}: every record_box_probe column is the second probe's"
    );
    assert_eq!(
        record.probe_spec_digest.as_deref(),
        Some(crate::prompt::digest::sha256_hex("two").as_str()),
        "{CASE}: the spec digest is the second probe's"
    );
    assert_eq!(
        record
            .tools
            .iter()
            .map(|tool| (tool.name.as_str(), tool.version.as_str(), tool.probed_at))
            .collect::<Vec<_>>(),
        vec![("b", "2.1", at2), ("c", "3.0", at2)],
        "{CASE}: the second probe's tool set replaces the first's, never merged"
    );
    assert_eq!(
        (
            row.hostname.as_str(),
            &row.declared_tags,
            row.edit_version,
            row.kind,
            row.parent_box_id,
        ),
        (
            fresh.row.hostname.as_str(),
            &fresh.row.declared_tags,
            fresh.row.edit_version,
            BoxKind::Container,
            Some(ids::BOX),
        ),
        "{CASE}: a probe never writes what a person or registration owns"
    );
    assert_eq!(
        (written.probed_at, written.image_digest.as_deref()),
        (Some(at2), Some(image_digest_of("two").as_str())),
        "{CASE}: the second probe's instant and digest"
    );
    assert_eq!(
        box_record(store, CASE, ids::BOX).await,
        host,
        "{CASE}: the parent machine is untouched"
    );
    assert_eq!(
        written.status_with(TargetKind::ALL, Some(row), Some(&host.row)),
        TargetStatus::Ready,
        "{CASE}: probed, bound and on a host with docker is Ready"
    );
}

/// MOD-44 M1 P12: a `Failed` sets `probed_at` and `probe_error` and keeps the digest of the last
/// good probe, and the target derives `Unreachable`; a later `Probed` clears the error. Neither
/// writes the child box on a failure.
pub(super) async fn record_target_probe_failed_keeps_the_digest<S: WriteStore>(store: &S) {
    const CASE: &str = "record_target_probe_failed_keeps_the_digest";
    let mut host_probe = box_probe(ids::BOX, probe_clock(0), Vec::new(), "host");
    host_probe.probed_tags = vec!["docker".to_owned()];
    store.record_box_probe(&host_probe).await.expect(CASE);
    let (target, child) = bound_docker_target(store, CASE, "flaky docker").await;

    let never = store
        .record_target_probe(&failed(target.id, probe_clock(5), "image gone"))
        .await
        .expect(CASE);
    assert_eq!(
        (
            never.probed_at,
            never.probe_error.as_deref(),
            never.image_digest.as_deref()
        ),
        (Some(probe_clock(5)), Some("image gone"), None),
        "{CASE}: a first failure has no digest to keep"
    );

    store
        .record_target_probe(&probed(
            target.id,
            child,
            probe_clock(10),
            vec![probed_tool("a", "1.0")],
            "good",
        ))
        .await
        .expect(CASE);
    let child_before = box_record(store, CASE, child).await;
    let host = box_record(store, CASE, ids::BOX).await;

    let down = store
        .record_target_probe(&failed(
            target.id,
            probe_clock(20),
            "docker: Cannot connect to the Docker daemon",
        ))
        .await
        .expect(CASE);
    assert_eq!(
        (
            down.probed_at,
            down.probe_error.as_deref(),
            down.image_digest.as_deref()
        ),
        (
            Some(probe_clock(20)),
            Some("docker: Cannot connect to the Docker daemon"),
            Some(image_digest_of("good").as_str()),
        ),
        "{CASE}: a failure sets the error and keeps the digest"
    );
    assert_eq!(
        store.target(target.id).await.expect(CASE),
        down,
        "{CASE}: the answer is the target as stored"
    );
    assert_eq!(
        box_record(store, CASE, child).await,
        child_before,
        "{CASE}: a failure writes no box"
    );
    assert_eq!(
        down.status_with(TargetKind::ALL, Some(&child_before.row), Some(&host.row)),
        TargetStatus::Unreachable,
        "{CASE}: a failed probe is Unreachable"
    );

    let up = store
        .record_target_probe(&probed(
            target.id,
            child,
            probe_clock(30),
            vec![probed_tool("a", "1.1")],
            "again",
        ))
        .await
        .expect(CASE);
    assert_eq!(
        (
            up.probed_at,
            up.probe_error.as_deref(),
            up.image_digest.as_deref()
        ),
        (
            Some(probe_clock(30)),
            None,
            Some(image_digest_of("again").as_str())
        ),
        "{CASE}: a later good probe clears the error"
    );
    let child_row = box_record(store, CASE, child).await.row;
    assert_eq!(
        up.status_with(TargetKind::ALL, Some(&child_row), Some(&host.row)),
        TargetStatus::Ready,
        "{CASE}: and the target is Ready again"
    );
}

/// MOD-44 M1 P12: `record_target_probe` refuses in its documented order, each probe built to hit
/// every later refusal too, and no refusal writes a box or a target.
pub(super) async fn record_target_probe_refusals_write_nothing<S: WriteStore>(store: &S) {
    const CASE: &str = "record_target_probe_refusals_write_nothing";
    let (target, child) = bound_docker_target(store, CASE, "strict docker").await;
    let unbound = store
        .create_target(new_target("unbound docker", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    let retired = store
        .create_target(new_target("old docker", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    let retired = match store
        .retire_target(retired.id, retired.updated_at)
        .await
        .expect(CASE)
    {
        CasOutcome::Applied(row) => row,
        other => panic!("{CASE}: retiring an unused target applies, got {other:?}"),
    };
    let boxes = store.boxes().await.expect(CASE);
    let targets = store.targets().await.expect(CASE);

    // Every later refusal at once: a probe of another box, a bad digest and a repeated tool.
    let worst = |id: TargetId| {
        let mut probe = probed(
            id,
            ids::BOX,
            probe_clock(10),
            vec![probed_tool("a", "1.0"), probed_tool("a", "1.1")],
            "worst",
        );
        if let TargetProbeOutcome::Probed { image_digest, .. } = &mut probe.outcome {
            *image_digest = Some("sha256:NOT-HEX".to_owned());
        }
        // And a prober naming no box, the last refusal (MOD-131 M1, P9).
        probe.by = BoxId::new();
        probe
    };

    // 1. An unknown target.
    let unknown = TargetId::new();
    match store.record_target_probe(&worst(unknown)).await {
        Err(StoreError::NotFound { entity, id }) => {
            assert_eq!((entity, id), ("target", unknown.to_string()), "{CASE}");
        }
        other => panic!("{CASE}: an unknown target is NotFound, got {other:?}"),
    }
    // 2. The local target.
    constraint_exactly(
        CASE,
        store
            .record_target_probe(&worst(seed::LOCAL_TARGET_ID))
            .await,
        &crate::model::target_takes_no_probe(seed::LOCAL_TARGET_NAME),
        "the local target",
    );
    // 3. A retired target, unbound too.
    constraint_exactly(
        CASE,
        store.record_target_probe(&worst(retired.id)).await,
        &target_retired(&retired.name),
        "a retired target",
    );
    // 4. No bound box, for either outcome.
    constraint_exactly(
        CASE,
        store.record_target_probe(&worst(unbound.id)).await,
        &crate::model::target_not_bound(&unbound.name),
        "an unbound target",
    );
    constraint_exactly(
        CASE,
        store
            .record_target_probe(&failed(unbound.id, probe_clock(10), ""))
            .await,
        &crate::model::target_not_bound(&unbound.name),
        "a failure of an unbound target",
    );
    // 5. A probe of another box.
    constraint_exactly(
        CASE,
        store.record_target_probe(&worst(target.id)).await,
        &crate::model::probe_of_another_box(&target.name, ids::BOX, child),
        "a probe of the parent machine",
    );
    // 6. A digest of the wrong shape, before the repeated tool.
    for digest in [
        "sha256:NOT-HEX".to_owned(),
        crate::prompt::digest::sha256_hex("bare"),
        format!("sha256:{}", "A".repeat(64)),
        format!("sha256:{}", "a".repeat(63)),
        format!("sha512:{}", "a".repeat(64)),
        String::new(),
    ] {
        let mut probe = worst(target.id);
        if let TargetProbeOutcome::Probed {
            child: box_probe,
            image_digest,
            ..
        } = &mut probe.outcome
        {
            box_probe.box_id = child;
            *image_digest = Some(digest.clone());
        }
        constraint_exactly(
            CASE,
            store.record_target_probe(&probe).await,
            &crate::model::image_digest_refused(&target.name, &digest),
            &format!("the digest {digest:?}"),
        );
    }
    // 7. A blank error (empty or whitespace only), or one with a NUL; or a NUL in arch.
    for blank in ["", "   ", "\t\n"] {
        constraint_exactly(
            CASE,
            store
                .record_target_probe(&failed(target.id, probe_clock(10), blank))
                .await,
            &crate::model::probe_error_is_blank(&target.name),
            &format!("a blank error {blank:?}"),
        );
    }
    constraint_exactly(
        CASE,
        store
            .record_target_probe(&failed(target.id, probe_clock(10), "lost\u{0}"))
            .await,
        &has_nul("target.probe_error"),
        "an error with a NUL",
    );
    let mut nul_arch = probed(
        target.id,
        child,
        probe_clock(10),
        vec![probed_tool("a", "1.0"), probed_tool("a", "1.1")],
        "nul-arch",
    );
    if let TargetProbeOutcome::Probed { arch, .. } = &mut nul_arch.outcome {
        *arch = "x86_64\u{0}".to_owned();
    }
    constraint_exactly(
        CASE,
        store.record_target_probe(&nul_arch).await,
        &has_nul("box.arch"),
        "an arch with a NUL",
    );
    // 8. record_box_probe's own Constraints: a repeated tool name, a malformed spec digest.
    let repeated = probed(
        target.id,
        child,
        probe_clock(10),
        vec![probed_tool("a", "1.0"), probed_tool("a", "1.1")],
        "repeated",
    );
    let outcome = store.record_target_probe(&repeated).await;
    assert!(
        matches!(outcome, Err(StoreError::Constraint(_))),
        "{CASE}: a repeated tool name is a Constraint, got {outcome:?}"
    );
    let mut malformed = probed(
        target.id,
        child,
        probe_clock(10),
        vec![probed_tool("a", "1.0")],
        "malformed",
    );
    if let TargetProbeOutcome::Probed {
        child: box_probe, ..
    } = &mut malformed.outcome
    {
        box_probe.spec_digest = "abc".to_owned();
    }
    let outcome = store.record_target_probe(&malformed).await;
    assert!(
        matches!(outcome, Err(StoreError::Constraint(_))),
        "{CASE}: a malformed spec digest is a Constraint, got {outcome:?}"
    );

    assert_eq!(
        store.boxes().await.expect(CASE),
        boxes,
        "{CASE}: no refusal wrote a box"
    );
    assert_eq!(
        store.targets().await.expect(CASE),
        targets,
        "{CASE}: no refusal wrote a target"
    );
}

/// An `ssh` target named `name` bound to a fresh remote box registered under the fixture box
/// (MOD-131 M1, P9).
pub(super) async fn bound_ssh_target<S: WriteStore>(
    store: &S,
    case: &str,
    name: &str,
) -> (Target, BoxId) {
    let target = store
        .create_target(new_target(name, TargetKind::Ssh, json!({})))
        .await
        .expect(case);
    let remote = BoxId::new();
    let bound = store
        .bind_remote_box(NewRemoteBox {
            id: remote,
            owner: ids::BOX,
            hostname: format!("{name} host"),
            os_family: OsFamily::Linux,
            target: target.id,
        })
        .await
        .expect(case);
    (bound.target, remote)
}

/// MOD-131 M1 (P9): `bind_remote_box` registers a new machine box with the owner's user, the
/// given `os_family`, no parent and nothing probed, and binds the `ssh` target to it; a repeat
/// on the same id answers the same pair and writes nothing. Each refusal fires in its order and
/// writes nothing: a blank or NUL hostname, an unknown or retired target, a kind other than
/// `ssh`, an unknown owner, a target bound to another box, and a stored id (this box, a
/// container, another target's remote box): no box is reused.
pub(super) async fn bind_remote_box_creates_binds_and_refuses<S: WriteStore>(store: &S) {
    const CASE: &str = "bind_remote_box_creates_binds_and_refuses";
    let machine = fixture_box_row(store, CASE).await;
    let ssh = store
        .create_target(new_target("far ssh", TargetKind::Ssh, json!({})))
        .await
        .expect(CASE);
    let spare = store
        .create_target(new_target("spare ssh", TargetKind::Ssh, json!({})))
        .await
        .expect(CASE);
    let retired = store
        .create_target(new_target("old ssh", TargetKind::Ssh, json!({})))
        .await
        .expect(CASE);
    let retired = match store
        .retire_target(retired.id, retired.updated_at)
        .await
        .expect(CASE)
    {
        CasOutcome::Applied(row) => row,
        other => panic!("{CASE}: retiring an unused target applies, got {other:?}"),
    };
    let (docker, container) = bound_docker_target(store, CASE, "near docker").await;
    let remote = BoxId::new();
    let bind = |id: BoxId, owner: BoxId, target: TargetId| NewRemoteBox {
        id,
        owner,
        hostname: "far-host".to_owned(),
        os_family: OsFamily::Linux,
        target,
    };

    let first = store
        .bind_remote_box(bind(remote, ids::BOX, ssh.id))
        .await
        .expect(CASE);
    let row = &first.child;
    assert_eq!(row.id, remote, "{CASE}");
    assert_eq!(row.kind, BoxKind::Machine, "{CASE}: a remote is a machine");
    assert_eq!(row.parent_box_id, None, "{CASE}: with no parent");
    assert_eq!(
        row.user_id, machine.user_id,
        "{CASE}: the owner's user (P9)"
    );
    assert_eq!(row.hostname, "far-host", "{CASE}: the caller's hostname");
    assert_eq!(
        row.os_family,
        Some(OsFamily::Linux),
        "{CASE}: the os_family given"
    );
    assert_eq!(
        (
            row.os_version.as_str(),
            row.arch.as_str(),
            row.htui_version.as_str()
        ),
        ("", "", ""),
        "{CASE}: nothing probed"
    );
    assert!(
        row.probed_tags.is_empty() && row.declared_tags.is_empty(),
        "{CASE}: no tags"
    );
    assert_eq!(row.edit_version, 0, "{CASE}: never edited");
    assert_eq!(row.last_probed_at, None, "{CASE}: never probed");
    assert_eq!(
        Target {
            box_id: None,
            updated_at: ssh.updated_at,
            ..first.target.clone()
        },
        ssh,
        "{CASE}: binding moves box_id and updated_at only"
    );
    assert_eq!(
        first.target.box_id,
        Some(remote),
        "{CASE}: the target is bound to the remote box"
    );
    assert_eq!(
        store.target(ssh.id).await.expect(CASE),
        first.target,
        "{CASE}: target() reads the binding"
    );
    let listed = store.boxes().await.expect(CASE);
    assert_eq!(
        listed
            .iter()
            .find(|record| record.row.id == remote)
            .map(|record| &record.row),
        Some(&first.child),
        "{CASE}: boxes() lists the remote box as written"
    );

    // A repeat answers the same pair and writes nothing.
    let again = store
        .bind_remote_box(bind(remote, ids::BOX, ssh.id))
        .await
        .expect(CASE);
    assert_eq!(again, first, "{CASE}: a repeat answers the same pair");
    assert_eq!(
        store.boxes().await.expect(CASE),
        listed,
        "{CASE}: a repeat writes no box"
    );

    // 1. A blank hostname or a NUL in it, before the target is read.
    let unknown_target = TargetId::new();
    for (hostname, sentence) in [
        ("", box_hostname_is_blank()),
        ("  ", box_hostname_is_blank()),
        ("far\u{0}", has_nul("box.hostname")),
    ] {
        constraint_exactly(
            CASE,
            store
                .bind_remote_box(NewRemoteBox {
                    hostname: hostname.to_owned(),
                    ..bind(BoxId::new(), ids::BOX, unknown_target)
                })
                .await,
            &sentence,
            &format!("the hostname {hostname:?}"),
        );
    }
    // 2. An unknown target, then a retired one.
    match store
        .bind_remote_box(bind(BoxId::new(), BoxId::new(), unknown_target))
        .await
    {
        Err(StoreError::NotFound { entity, id }) => {
            assert_eq!(
                (entity, id),
                ("target", unknown_target.to_string()),
                "{CASE}"
            );
        }
        other => panic!("{CASE}: an unknown target is NotFound, got {other:?}"),
    }
    constraint_exactly(
        CASE,
        store
            .bind_remote_box(bind(BoxId::new(), BoxId::new(), retired.id))
            .await,
        &target_retired(&retired.name),
        "a retired target",
    );
    // 3. A kind other than ssh, before the owner is read.
    for (target, name, kind) in [
        (docker.id, docker.name.as_str(), TargetKind::Docker),
        (
            seed::LOCAL_TARGET_ID,
            seed::LOCAL_TARGET_NAME,
            TargetKind::Local,
        ),
    ] {
        constraint_exactly(
            CASE,
            store
                .bind_remote_box(bind(BoxId::new(), BoxId::new(), target))
                .await,
            &target_takes_no_machine(name, kind),
            &format!("a {kind} target"),
        );
    }
    // 4. An unknown owner.
    let nowhere = BoxId::new();
    constraint_exactly(
        CASE,
        store
            .bind_remote_box(bind(BoxId::new(), nowhere, spare.id))
            .await,
        &references_no_row("owner", nowhere, "box"),
        "an unknown owner",
    );
    // 5. A target bound to another box, even when the id is stored too.
    for id in [BoxId::new(), ids::BOX] {
        constraint_exactly(
            CASE,
            store.bind_remote_box(bind(id, ids::BOX, ssh.id)).await,
            &target_bound_elsewhere(&ssh.name, remote),
            "a target bound to another remote",
        );
    }
    // 6. A stored id: this box, a container, another target's remote box.
    for (id, what) in [
        (ids::BOX, "this box"),
        (container, "a container"),
        (remote, "a box bound to another target"),
    ] {
        constraint_exactly(
            CASE,
            store.bind_remote_box(bind(id, ids::BOX, spare.id)).await,
            &box_not_a_remote(id),
            what,
        );
    }
    assert_eq!(
        store.boxes().await.expect(CASE),
        listed,
        "{CASE}: no refusal wrote a box"
    );
    for row in [&first.target, &spare, &retired] {
        assert_eq!(
            &store.target(row.id).await.expect(CASE),
            row,
            "{CASE}: no refusal wrote {}",
            row.name
        );
    }
}

/// MOD-131 M1 (P9): a probe of an `ssh` target carries no digest. With none it fills the remote
/// box (`os_family`, `arch`, the probe columns) and the target (`probed_at`, `probed_by`, no
/// error, no digest); with one it is `target_takes_no_digest` and writes nothing. A failure
/// records `probed_by` too.
pub(super) async fn record_target_probe_on_ssh_takes_no_digest<S: WriteStore>(store: &S) {
    const CASE: &str = "record_target_probe_on_ssh_takes_no_digest";
    let (target, remote) = bound_ssh_target(store, CASE, "probed ssh").await;
    let boxes = store.boxes().await.expect(CASE);
    let at = probe_clock(10);
    let mut with_digest = probed(
        target.id,
        remote,
        at,
        vec![probed_tool("git", "2.43")],
        "ssh",
    );
    constraint_exactly(
        CASE,
        store.record_target_probe(&with_digest).await,
        &crate::model::target_takes_no_digest(&target.name),
        "an ssh probe with a digest",
    );
    assert_eq!(
        store.boxes().await.expect(CASE),
        boxes,
        "{CASE}: the refusal wrote no box"
    );
    assert_eq!(
        store.target(target.id).await.expect(CASE),
        target,
        "{CASE}: the refusal wrote no target"
    );

    if let TargetProbeOutcome::Probed { image_digest, .. } = &mut with_digest.outcome {
        *image_digest = None;
    }
    let written = store.record_target_probe(&with_digest).await.expect(CASE);
    assert_eq!(
        (
            written.probed_at,
            written.probed_by,
            written.probe_error.as_deref(),
            written.image_digest.as_deref(),
        ),
        (Some(at), Some(ids::BOX), None, None),
        "{CASE}: probed_at and probed_by set, no error, no digest"
    );
    assert_eq!(
        store.target(target.id).await.expect(CASE),
        written,
        "{CASE}: the answer is the target as stored"
    );
    let row = box_record(store, CASE, remote).await.row;
    assert_eq!(
        (
            row.os_family,
            row.arch.as_str(),
            row.last_probed_at,
            row.kind
        ),
        (
            Some(OsFamily::Linux),
            "arch-ssh",
            Some(at),
            BoxKind::Machine
        ),
        "{CASE}: the remote box holds the probe"
    );
    assert_eq!(
        written.status_with(TargetKind::ALL, Some(&row), Some(&row)),
        TargetStatus::Ready,
        "{CASE}: a probed ssh target needs no docker tag"
    );

    let down = store
        .record_target_probe(&failed(
            target.id,
            probe_clock(20),
            "ssh: connection refused",
        ))
        .await
        .expect(CASE);
    assert_eq!(
        (
            down.probed_at,
            down.probed_by,
            down.probe_error.as_deref(),
            down.image_digest.as_deref(),
        ),
        (
            Some(probe_clock(20)),
            Some(ids::BOX),
            Some("ssh: connection refused"),
            None
        ),
        "{CASE}: a failure records probed_by as well"
    );
}

/// MOD-131 M1 (P9): a `Probed` of a `docker` target with no digest is `image_digest_required`
/// (before a malformed one is looked at, after a probe of another box), with one it is written;
/// both outcomes record `probed_by`, and a `by` naming no box is
/// `references_no_row("target.probed_by_box_id")`, decided after the box-probe refusals, for a
/// failure too. No refusal writes a box or a target. An `ssh_docker` target needs its digest as
/// a `docker` one does (`enrolled` is pinned in `probe_digest_refusal`'s unit test: no store
/// writer binds one in M1).
pub(super) async fn record_target_probe_needs_a_digest_and_a_known_prober<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "record_target_probe_needs_a_digest_and_a_known_prober";
    let (target, child) = bound_docker_target(store, CASE, "digest docker").await;
    let boxes = store.boxes().await.expect(CASE);
    let at = probe_clock(10);
    let good = probed(target.id, child, at, vec![probed_tool("a", "1.0")], "good");
    let without = |mut probe: TargetProbe| {
        if let TargetProbeOutcome::Probed { image_digest, .. } = &mut probe.outcome {
            *image_digest = None;
        }
        probe
    };

    // A probe of another box comes first, then the missing digest.
    let mut elsewhere = without(good.clone());
    if let TargetProbeOutcome::Probed { child, .. } = &mut elsewhere.outcome {
        child.box_id = ids::BOX;
    }
    constraint_exactly(
        CASE,
        store.record_target_probe(&elsewhere).await,
        &crate::model::probe_of_another_box(&target.name, ids::BOX, child),
        "a digest-less probe of the parent machine",
    );
    constraint_exactly(
        CASE,
        store.record_target_probe(&without(good.clone())).await,
        &crate::model::image_digest_required(&target.name),
        "a docker probe with no digest",
    );

    // An unknown prober, after every other refusal: a repeated tool still wins.
    let nobody = BoxId::new();
    let mut repeated = probed(
        target.id,
        child,
        at,
        vec![probed_tool("a", "1.0"), probed_tool("a", "1.1")],
        "repeated",
    );
    repeated.by = nobody;
    let outcome = store.record_target_probe(&repeated).await;
    assert!(
        matches!(&outcome, Err(StoreError::Constraint(sentence))
            if *sentence != references_no_row("target.probed_by_box_id", nobody, "box")),
        "{CASE}: a repeated tool name is refused before the prober, got {outcome:?}"
    );
    let unknown_by = TargetProbe {
        by: nobody,
        ..good.clone()
    };
    constraint_exactly(
        CASE,
        store.record_target_probe(&unknown_by).await,
        &references_no_row("target.probed_by_box_id", nobody, "box"),
        "an unknown prober",
    );
    constraint_exactly(
        CASE,
        store
            .record_target_probe(&TargetProbe {
                by: nobody,
                ..failed(target.id, at, "gone")
            })
            .await,
        &references_no_row("target.probed_by_box_id", nobody, "box"),
        "a failure by an unknown prober",
    );
    assert_eq!(
        store.boxes().await.expect(CASE),
        boxes,
        "{CASE}: no refusal wrote a box"
    );
    assert_eq!(
        store.target(target.id).await.expect(CASE),
        target,
        "{CASE}: no refusal wrote the target"
    );

    // With its digest it is written, by its prober; a failure records its prober too.
    let written = store.record_target_probe(&good).await.expect(CASE);
    assert_eq!(
        (
            written.probed_at,
            written.probed_by,
            written.image_digest.as_deref()
        ),
        (
            Some(at),
            Some(ids::BOX),
            Some(image_digest_of("good").as_str())
        ),
        "{CASE}: a docker probe with its digest is written as before, with probed_by"
    );
    let down = store
        .record_target_probe(&TargetProbe {
            by: child,
            ..failed(target.id, probe_clock(20), "image gone")
        })
        .await
        .expect(CASE);
    assert_eq!(
        (down.probed_at, down.probed_by, down.probe_error.as_deref()),
        (Some(probe_clock(20)), Some(child), Some("image gone")),
        "{CASE}: a failure records the box that ran it"
    );
    assert_eq!(
        store.target(target.id).await.expect(CASE),
        down,
        "{CASE}: the answer is the target as stored"
    );

    // An ssh_docker target's container needs its digest too.
    let (remote, _, container) = bound_ssh_docker_target(store, CASE, "digest ssh docker").await;
    let remote_good = probed(remote.id, container, at, Vec::new(), "remote");
    constraint_exactly(
        CASE,
        store
            .record_target_probe(&without(remote_good.clone()))
            .await,
        &crate::model::image_digest_required(&remote.name),
        "an ssh_docker probe with no digest",
    );
    assert_eq!(
        store.target(remote.id).await.expect(CASE),
        remote,
        "{CASE}: the ssh_docker refusal wrote nothing"
    );
    assert_eq!(
        store
            .record_target_probe(&remote_good)
            .await
            .expect(CASE)
            .image_digest,
        Some(image_digest_of("remote")),
        "{CASE}: an ssh_docker probe with its digest is written"
    );
}

/// MOD-131 M1 F1: an `ssh` target bound to its remote box is `target_has_remote_box` on delete,
/// in both stores, after `target_has_runs`, and the box stays remote (out of `box_choices`,
/// refused by `box_target`). An unbound `ssh` target deletes as before, and so does a `docker`
/// target bound to its container.
pub(super) async fn delete_target_refuses_an_ssh_target_bound_to_its_remote_box<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "delete_target_refuses_an_ssh_target_bound_to_its_remote_box";
    let (ssh, remote) = bound_ssh_target(store, CASE, "kept ssh").await;
    constraint_exactly(
        CASE,
        store.delete_target(ssh.id).await,
        &target_has_remote_box("kept ssh"),
        "a delete of a bound ssh target",
    );
    assert_eq!(
        store.target(ssh.id).await.expect(CASE),
        ssh,
        "{CASE}: the refusal deleted nothing"
    );
    let item = mint_tagged(CASE, store, "still nowhere remote", &[]).await;
    assert!(
        store
            .box_choices(item)
            .await
            .expect(CASE)
            .boxes
            .iter()
            .all(|choice| choice.box_id != remote),
        "{CASE}: the remote box stays out of box_choices"
    );
    constraint_exactly(
        CASE,
        store.box_target(remote).await,
        &box_target_is_remote("kept ssh host", &ssh.name),
        "box_target on the kept remote box",
    );

    // Run history is refused first.
    let (ran, _) = bound_ssh_target(store, CASE, "ran ssh").await;
    store
        .create_run(NewRun {
            target: Some(ResolvedTarget {
                target: ran.id,
                source: TargetSource::Item,
            }),
            ..new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new())
        })
        .await
        .expect(CASE);
    constraint_exactly(
        CASE,
        store.delete_target(ran.id).await,
        &target_has_runs("ran ssh", 1),
        "a delete of a bound ssh target with a run",
    );

    // Unbound ssh and a docker target with its container delete as before.
    let unbound = store
        .create_target(new_target("loose ssh", TargetKind::Ssh, json!({})))
        .await
        .expect(CASE);
    store.delete_target(unbound.id).await.expect(CASE);
    let (docker, _) = bound_docker_target(store, CASE, "gone docker").await;
    store.delete_target(docker.id).await.expect(CASE);
    for gone in [unbound.id, docker.id] {
        match store.target(gone).await {
            Err(StoreError::NotFound { entity, .. }) => assert_eq!(entity, "target", "{CASE}"),
            other => panic!("{CASE}: a deleted target is NotFound, got {other:?}"),
        }
    }
}

/// MOD-131 M1 (P9): a remote box, the machine an `ssh` target is bound to, runs no htui to claim
/// work: `box_choices` leaves it out, and `box_target` refuses it with `box_target_is_remote`
/// naming the target, writing no target.
pub(super) async fn remote_boxes_stay_out_of_dispatch<S: WriteStore>(store: &S) {
    const CASE: &str = "remote_boxes_stay_out_of_dispatch";
    let (ssh, remote) = bound_ssh_target(store, CASE, "dispatch ssh").await;
    let item = mint_tagged(CASE, store, "goes nowhere remote", &[]).await;
    let choices = store.box_choices(item).await.expect(CASE);
    assert!(
        choices.boxes.iter().any(|choice| choice.box_id == ids::BOX),
        "{CASE}: this machine is still listed"
    );
    assert!(
        choices.boxes.iter().all(|choice| choice.box_id != remote),
        "{CASE}: the remote box is left out"
    );
    let targets = store.targets().await.expect(CASE);
    constraint_exactly(
        CASE,
        store.box_target(remote).await,
        &box_target_is_remote("dispatch ssh host", &ssh.name),
        "box_target on a remote box",
    );
    assert_eq!(
        store.targets().await.expect(CASE),
        targets,
        "{CASE}: the refusal wrote no target"
    );
}

/// An `ssh_docker` target named `name` bound to a fresh container on a fresh remote machine,
/// both registered under the fixture box (MOD-131 M3, P37): the target, the machine, the
/// container. The machine's hostname is `<name> host`, the container's `<name> container`.
pub(super) async fn bound_ssh_docker_target<S: WriteStore>(
    store: &S,
    case: &str,
    name: &str,
) -> (Target, BoxId, BoxId) {
    let target = store
        .create_target(new_target(name, TargetKind::SshDocker, json!({})))
        .await
        .expect(case);
    let (machine, container) = (BoxId::new(), BoxId::new());
    let bound = store
        .bind_remote_container(NewRemoteContainer {
            machine,
            container,
            owner: ids::BOX,
            hostname: format!("{name} host"),
            os_family: OsFamily::Linux,
            arch: "x86_64".to_owned(),
            container_hostname: format!("{name} container"),
            target: target.id,
        })
        .await
        .expect(case);
    (bound.target, machine, container)
}

/// MOD-131 M3 (P37): `bind_remote_container` registers a new machine (no parent, the owner's
/// user, the given `os_family` and `arch`, nothing probed) and a new container under it (no
/// `os_family`, no `arch`), and binds the `ssh_docker` target to the container; a repeat answers
/// the same pair and writes nothing. Each refusal fires in its order and writes nothing: a blank
/// or NUL hostname (either one) or a NUL arch, an unknown or retired target (a retired one of
/// another kind too), a kind other than `ssh_docker`, an unknown owner (of a bound target too), a
/// target bound to another box, and a stored machine or container id, or one id for both: no box
/// is reused.
pub(super) async fn bind_remote_container_creates_binds_and_refuses<S: WriteStore>(store: &S) {
    const CASE: &str = "bind_remote_container_creates_binds_and_refuses";
    let this = fixture_box_row(store, CASE).await;
    let wanted = store
        .create_target(new_target(
            "far ssh docker",
            TargetKind::SshDocker,
            json!({}),
        ))
        .await
        .expect(CASE);
    let spare = store
        .create_target(new_target(
            "spare ssh docker",
            TargetKind::SshDocker,
            json!({}),
        ))
        .await
        .expect(CASE);
    let retired = store
        .create_target(new_target(
            "old ssh docker",
            TargetKind::SshDocker,
            json!({}),
        ))
        .await
        .expect(CASE);
    let retired = match store
        .retire_target(retired.id, retired.updated_at)
        .await
        .expect(CASE)
    {
        CasOutcome::Applied(row) => row,
        other => panic!("{CASE}: retiring an unused target applies, got {other:?}"),
    };
    let retired_ssh = store
        .create_target(new_target("old plain ssh", TargetKind::Ssh, json!({})))
        .await
        .expect(CASE);
    let retired_ssh = match store
        .retire_target(retired_ssh.id, retired_ssh.updated_at)
        .await
        .expect(CASE)
    {
        CasOutcome::Applied(row) => row,
        other => panic!("{CASE}: retiring an unused ssh target applies, got {other:?}"),
    };
    let ssh = store
        .create_target(new_target("plain ssh", TargetKind::Ssh, json!({})))
        .await
        .expect(CASE);
    let (docker, docker_child) = bound_docker_target(store, CASE, "near docker").await;
    let (_, ssh_remote) = bound_ssh_target(store, CASE, "other ssh").await;
    let (machine, container) = (BoxId::new(), BoxId::new());
    let bind =
        |machine: BoxId, container: BoxId, owner: BoxId, target: TargetId| NewRemoteContainer {
            machine,
            container,
            owner,
            hostname: "far-docker-host".to_owned(),
            os_family: OsFamily::Linux,
            arch: "x86_64".to_owned(),
            container_hostname: "far-docker-container".to_owned(),
            target,
        };

    let first = store
        .bind_remote_container(bind(machine, container, ids::BOX, wanted.id))
        .await
        .expect(CASE);
    let child = &first.child;
    assert_eq!(child.id, container, "{CASE}: the answer is the container");
    assert_eq!(child.kind, BoxKind::Container, "{CASE}");
    assert_eq!(
        child.parent_box_id,
        Some(machine),
        "{CASE}: the container's parent is the machine"
    );
    assert_eq!(child.user_id, this.user_id, "{CASE}: the owner's user");
    assert_eq!(child.hostname, "far-docker-container", "{CASE}");
    assert_eq!(
        child.os_family, None,
        "{CASE}: a container has no os_family"
    );
    let listed = store.boxes().await.expect(CASE);
    assert_eq!(
        listed
            .iter()
            .find(|record| record.row.id == container)
            .map(|record| &record.row),
        Some(&first.child),
        "{CASE}: boxes() lists the container as written"
    );
    let remote = listed
        .iter()
        .find(|record| record.row.id == machine)
        .map(|record| record.row.clone())
        .unwrap_or_else(|| panic!("{CASE}: boxes() lists the machine"));
    assert_eq!(
        remote.kind,
        BoxKind::Machine,
        "{CASE}: the remote is a machine"
    );
    assert_eq!(remote.parent_box_id, None, "{CASE}: with no parent");
    assert_eq!(remote.user_id, this.user_id, "{CASE}: the owner's user");
    assert_eq!(remote.hostname, "far-docker-host", "{CASE}: uname -n");
    assert_eq!(remote.os_family, Some(OsFamily::Linux), "{CASE}");
    assert_eq!(
        remote.arch, "x86_64",
        "{CASE}: the machine's arch, as the bind names it"
    );
    assert_eq!(
        first.child.arch, "",
        "{CASE}: the container's arch is its probe's"
    );
    for row in [&remote, &first.child] {
        assert_eq!(
            (row.os_version.as_str(), row.htui_version.as_str()),
            ("", ""),
            "{CASE}: nothing probed on {}",
            row.hostname
        );
        assert!(
            row.probed_tags.is_empty() && row.declared_tags.is_empty(),
            "{CASE}: no tags on {}",
            row.hostname
        );
        assert_eq!(row.edit_version, 0, "{CASE}: never edited");
        assert_eq!(row.last_probed_at, None, "{CASE}: never probed");
    }
    assert_eq!(
        Target {
            box_id: None,
            updated_at: wanted.updated_at,
            ..first.target.clone()
        },
        wanted,
        "{CASE}: binding moves box_id and updated_at only"
    );
    assert_eq!(
        first.target.box_id,
        Some(container),
        "{CASE}: the target is bound to the container"
    );
    assert_eq!(
        store.target(wanted.id).await.expect(CASE),
        first.target,
        "{CASE}: target() reads the binding"
    );

    // A repeat answers the same pair and writes nothing.
    let again = store
        .bind_remote_container(bind(machine, container, ids::BOX, wanted.id))
        .await
        .expect(CASE);
    assert_eq!(again, first, "{CASE}: a repeat answers the same pair");
    assert_eq!(
        store.boxes().await.expect(CASE),
        listed,
        "{CASE}: a repeat writes no box"
    );

    // 1. A blank hostname or a NUL in either, before the target is read.
    let unknown_target = TargetId::new();
    for (hostname, container_hostname, sentence) in [
        ("", "ctr", box_hostname_is_blank()),
        ("  ", "ctr", box_hostname_is_blank()),
        ("far\u{0}", "ctr", has_nul("box.hostname")),
        ("far", "", box_hostname_is_blank()),
        ("far", " ", box_hostname_is_blank()),
        ("far", "ctr\u{0}", has_nul("box.hostname")),
    ] {
        constraint_exactly(
            CASE,
            store
                .bind_remote_container(NewRemoteContainer {
                    hostname: hostname.to_owned(),
                    container_hostname: container_hostname.to_owned(),
                    ..bind(BoxId::new(), BoxId::new(), ids::BOX, unknown_target)
                })
                .await,
            &sentence,
            &format!("the hostnames {hostname:?} and {container_hostname:?}"),
        );
    }
    constraint_exactly(
        CASE,
        store
            .bind_remote_container(NewRemoteContainer {
                arch: "x86\u{0}".to_owned(),
                ..bind(BoxId::new(), BoxId::new(), ids::BOX, unknown_target)
            })
            .await,
        &has_nul("box.arch"),
        "a NUL in the arch",
    );
    // 2. An unknown target, then a retired one, of any kind (retired before the kind).
    match store
        .bind_remote_container(bind(
            BoxId::new(),
            BoxId::new(),
            BoxId::new(),
            unknown_target,
        ))
        .await
    {
        Err(StoreError::NotFound { entity, id }) => {
            assert_eq!(
                (entity, id),
                ("target", unknown_target.to_string()),
                "{CASE}"
            );
        }
        other => panic!("{CASE}: an unknown target is NotFound, got {other:?}"),
    }
    constraint_exactly(
        CASE,
        store
            .bind_remote_container(bind(BoxId::new(), BoxId::new(), BoxId::new(), retired.id))
            .await,
        &target_retired(&retired.name),
        "a retired target",
    );
    constraint_exactly(
        CASE,
        store
            .bind_remote_container(bind(
                BoxId::new(),
                BoxId::new(),
                BoxId::new(),
                retired_ssh.id,
            ))
            .await,
        &target_retired(&retired_ssh.name),
        "a retired ssh target",
    );
    // 3. A kind other than ssh_docker, before the owner is read.
    for (target, name, kind) in [
        (ssh.id, ssh.name.as_str(), TargetKind::Ssh),
        (docker.id, docker.name.as_str(), TargetKind::Docker),
        (
            seed::LOCAL_TARGET_ID,
            seed::LOCAL_TARGET_NAME,
            TargetKind::Local,
        ),
    ] {
        constraint_exactly(
            CASE,
            store
                .bind_remote_container(bind(BoxId::new(), BoxId::new(), BoxId::new(), target))
                .await,
            &target_takes_no_remote_container(name, kind),
            &format!("a {kind} target"),
        );
    }
    // 4. An unknown owner.
    let nowhere = BoxId::new();
    constraint_exactly(
        CASE,
        store
            .bind_remote_container(bind(BoxId::new(), BoxId::new(), nowhere, spare.id))
            .await,
        &references_no_row("owner", nowhere, "box"),
        "an unknown owner",
    );
    constraint_exactly(
        CASE,
        store
            .bind_remote_container(bind(BoxId::new(), BoxId::new(), nowhere, wanted.id))
            .await,
        &references_no_row("owner", nowhere, "box"),
        "an unknown owner of a bound target, before its binding",
    );
    // 5. A target bound to another box, even when the ids are stored too.
    for (machine_id, container_id) in [
        (BoxId::new(), BoxId::new()),
        (machine, BoxId::new()),
        (ids::BOX, docker_child),
    ] {
        constraint_exactly(
            CASE,
            store
                .bind_remote_container(bind(machine_id, container_id, ids::BOX, wanted.id))
                .await,
            &target_bound_elsewhere(&wanted.name, container),
            "a target bound to another container",
        );
    }
    // 6. A stored machine id (this box, a container, an ssh target's remote, this target's
    //    machine), then a stored container id (the same, behind a new machine).
    for (id, what) in [
        (ids::BOX, "this box"),
        (docker_child, "a docker container"),
        (ssh_remote, "an ssh target's remote box"),
        (machine, "another target's remote machine"),
        (container, "another target's container"),
    ] {
        constraint_exactly(
            CASE,
            store
                .bind_remote_container(bind(id, BoxId::new(), ids::BOX, spare.id))
                .await,
            &box_not_a_remote(id),
            &format!("{what} as the machine"),
        );
        constraint_exactly(
            CASE,
            store
                .bind_remote_container(bind(BoxId::new(), id, ids::BOX, spare.id))
                .await,
            &box_not_a_remote(id),
            &format!("{what} as the container"),
        );
    }
    //    One new id for both: the machine would be its own container's parent.
    let both = BoxId::new();
    constraint_exactly(
        CASE,
        store
            .bind_remote_container(bind(both, both, ids::BOX, spare.id))
            .await,
        &box_not_a_remote(both),
        "one id for the machine and the container",
    );
    assert_eq!(
        store.boxes().await.expect(CASE),
        listed,
        "{CASE}: no refusal wrote a box"
    );
    for row in [&first.target, &spare, &retired, &retired_ssh, &ssh] {
        assert_eq!(
            &store.target(row.id).await.expect(CASE),
            row,
            "{CASE}: no refusal wrote {}",
            row.name
        );
    }
}

/// MOD-131 M3 (P37): the machine an `ssh_docker` target's container runs on is a remote box, as
/// an `ssh` target's machine is (M1 P9): `box_choices` leaves it and its container out, and
/// `box_target` refuses it with `box_target_is_remote` naming the `ssh_docker` target, writing
/// no target; the container itself is a container (`box_target_refused`).
pub(super) async fn remote_container_machines_stay_out_of_dispatch<S: WriteStore>(store: &S) {
    const CASE: &str = "remote_container_machines_stay_out_of_dispatch";
    let (target, machine, container) =
        bound_ssh_docker_target(store, CASE, "dispatch ssh docker").await;
    let item = mint_tagged(CASE, store, "goes into no remote container", &[]).await;
    let choices = store.box_choices(item).await.expect(CASE);
    assert!(
        choices.boxes.iter().any(|choice| choice.box_id == ids::BOX),
        "{CASE}: this machine is still listed"
    );
    assert!(
        choices
            .boxes
            .iter()
            .all(|choice| choice.box_id != machine && choice.box_id != container),
        "{CASE}: the remote machine and its container are left out"
    );
    let targets = store.targets().await.expect(CASE);
    constraint_exactly(
        CASE,
        store.box_target(machine).await,
        &box_target_is_remote("dispatch ssh docker host", &target.name),
        "box_target on a remote container's machine",
    );
    constraint_exactly(
        CASE,
        store.box_target(container).await,
        &box_target_refused("dispatch ssh docker container"),
        "box_target on the container",
    );
    assert_eq!(
        store.targets().await.expect(CASE),
        targets,
        "{CASE}: the refusals wrote no target"
    );
}

/// MOD-131 M3 (P37): an `ssh_docker` target bound to its container is `target_has_remote_box` on
/// delete, as a bound `ssh` target is (M1 F1), and its machine stays remote (out of
/// `box_choices`, refused by `box_target`). An unbound `ssh_docker` target deletes as before.
pub(super) async fn delete_target_refuses_an_ssh_docker_target_bound_to_its_container<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "delete_target_refuses_an_ssh_docker_target_bound_to_its_container";
    let (target, machine, _) = bound_ssh_docker_target(store, CASE, "kept ssh docker").await;
    constraint_exactly(
        CASE,
        store.delete_target(target.id).await,
        &target_has_remote_box("kept ssh docker"),
        "a delete of a bound ssh_docker target",
    );
    assert_eq!(
        store.target(target.id).await.expect(CASE),
        target,
        "{CASE}: the refusal deleted nothing"
    );
    let item = mint_tagged(CASE, store, "still in no remote container", &[]).await;
    assert!(
        store
            .box_choices(item)
            .await
            .expect(CASE)
            .boxes
            .iter()
            .all(|choice| choice.box_id != machine),
        "{CASE}: the machine stays out of box_choices"
    );
    constraint_exactly(
        CASE,
        store.box_target(machine).await,
        &box_target_is_remote("kept ssh docker host", &target.name),
        "box_target on the kept machine",
    );

    let unbound = store
        .create_target(new_target(
            "loose ssh docker",
            TargetKind::SshDocker,
            json!({}),
        ))
        .await
        .expect(CASE);
    store.delete_target(unbound.id).await.expect(CASE);
    match store.target(unbound.id).await {
        Err(StoreError::NotFound { entity, .. }) => assert_eq!(entity, "target", "{CASE}"),
        other => panic!("{CASE}: a deleted target is NotFound, got {other:?}"),
    }
}

/// A `NewTarget` under a fresh id (MOD-130 M1 T2).
pub(super) fn new_target(name: &str, kind: TargetKind, locator: Value) -> NewTarget {
    NewTarget {
        id: TargetId::new(),
        name: name.to_owned(),
        kind,
        locator,
    }
}

/// MOD-130 M1 T2 (D1, P4, P10, blueprint B2): a target of each kind but `local` is created
/// unbound, with both stamps equal, and reads back as written; `targets()` lists it among the
/// rest in name byte order (an upper-case name first), and every one of them is `planned` in this
/// build but the unbound `docker`, `ssh` and `ssh_docker` ones, which are `unprepared` on Linux
/// (MOD-44 P34, MOD-131 M2 P30 and M3 P45), and the `enrolled` one, `unprepared` everywhere
/// (MOD-47 M3). A taken id, the local target's included, is
/// `already_exists` and writes nothing.
pub(super) async fn create_target_round_trips_every_kind_but_local<S: WriteStore>(store: &S) {
    const CASE: &str = "create_target_round_trips_every_kind_but_local";
    let news = [
        new_target(
            "alpha docker",
            TargetKind::Docker,
            json!({"context": "default", "image": "rust:1.95"}),
        ),
        new_target(
            "build ssh",
            TargetKind::Ssh,
            json!({"host": "build", "user": "me"}),
        ),
        new_target(
            "this box remote",
            TargetKind::SshDocker,
            json!({"host": "build", "docker": {"context": "remote"}}),
        ),
        new_target("Upper enrolled", TargetKind::Enrolled, json!({})),
    ];
    let mut created = Vec::new();
    for new in &news {
        let row = store.create_target(new.clone()).await.expect(CASE);
        assert_eq!(
            (row.id, &row.name, row.kind, &row.locator),
            (new.id, &new.name, new.kind, &new.locator),
            "{CASE}: the row is the input"
        );
        assert_eq!(row.box_id, None, "{CASE}: a created target is unbound (P4)");
        assert_eq!(
            (row.probed_at, &row.probe_error, row.retired_at),
            (None, &None, None),
            "{CASE}: never probed, never retired"
        );
        assert_eq!(
            row.created_at, row.updated_at,
            "{CASE}: both stamps are the insert's"
        );
        assert_eq!(
            store.target(row.id).await.expect(CASE),
            row,
            "{CASE}: target() reads the row create_target answered"
        );
        // MOD-44 P34, MOD-131 M2 P30 and M3 P45: docker, ssh and ssh_docker run on Linux, and
        // MOD-47 M3's enrolled everywhere; an unbound target is unprepared there.
        let want = if row.kind == TargetKind::Enrolled
            || (matches!(
                row.kind,
                TargetKind::Docker | TargetKind::Ssh | TargetKind::SshDocker
            ) && cfg!(target_os = "linux"))
        {
            TargetStatus::Unprepared
        } else {
            TargetStatus::Planned
        };
        assert_eq!(
            row.status(None, None),
            want,
            "{CASE}: {} is {want} in this build (D1)",
            row.kind
        );
        created.push(row);
    }

    let listed = store.targets().await.expect(CASE);
    let names: Vec<&str> = listed.iter().map(|row| row.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Upper enrolled",
            "alpha docker",
            "build ssh",
            seed::LOCAL_TARGET_NAME,
            "this box remote",
        ],
        "{CASE}: name byte order, the local target among the rest (P10)"
    );
    for row in &created {
        assert!(
            listed.contains(row),
            "{CASE}: targets() lists {} as written",
            row.name
        );
    }

    let mut again = news[0].clone();
    again.name = "another name".to_owned();
    constraint_exactly(
        CASE,
        store.create_target(news[0].clone()).await,
        &already_exists("target", news[0].id),
        "a repeat create",
    );
    constraint_exactly(
        CASE,
        store.create_target(again).await,
        &already_exists("target", news[0].id),
        "a taken id under another name",
    );
    constraint_exactly(
        CASE,
        store
            .create_target(NewTarget {
                id: seed::LOCAL_TARGET_ID,
                ..new_target("not local", TargetKind::Docker, json!({}))
            })
            .await,
        &already_exists("target", seed::LOCAL_TARGET_ID),
        "the local target's id with another kind",
    );
    assert_eq!(
        store.targets().await.expect(CASE),
        listed,
        "{CASE}: a refused create writes nothing"
    );
}

/// MOD-130 M1 T2 (P9, blueprint B2, B4): `create_target`'s refusals in their order, each in
/// the sentence both stores give it, each writing nothing: a `local` kind, then the name, then
/// the locator, then a taken id, then a taken name (the local target's name included).
pub(super) async fn create_target_refusals<S: WriteStore>(store: &S) {
    const CASE: &str = "create_target_refusals";
    let before = store.targets().await.expect(CASE);
    let kept = store
        .create_target(new_target("kept", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    let after_kept = store.targets().await.expect(CASE);
    assert_eq!(after_kept.len(), before.len() + 1, "{CASE}");

    // 1. A local kind, whatever else is wrong.
    constraint_exactly(
        CASE,
        store
            .create_target(new_target(" bad", TargetKind::Local, json!([])))
            .await,
        &target_built_in(),
        "a local kind with a bad name and locator",
    );
    constraint_exactly(
        CASE,
        store
            .create_target(new_target("second local", TargetKind::Local, json!({})))
            .await,
        &target_built_in(),
        "a second local target",
    );
    // 2. The name, before the locator.
    for bad in ["", " dev", "dev ", "de\nv", "de\u{0}v", &"x".repeat(65)] {
        constraint_exactly(
            CASE,
            store
                .create_target(new_target(bad, TargetKind::Docker, json!({"token": "x"})))
                .await,
            &target_name_refused(bad),
            &format!("the name {bad:?}"),
        );
    }
    // 3. The locator, before the id.
    for (locator, sentence) in [
        (
            json!({"password": "x"}),
            target_locator_refused("key `password` looks like a secret"),
        ),
        (
            json!({"docker": {"host": "tcp://u:p@h:2375"}}),
            target_locator_refused("the value at `docker.host` holds a password in a URL"),
        ),
        (
            json!(["dev"]),
            target_locator_refused("it is not a JSON object"),
        ),
        (json!({"host": "de\u{0}v"}), has_nul("target.locator")),
    ] {
        constraint_exactly(
            CASE,
            store
                .create_target(NewTarget {
                    id: kept.id,
                    ..new_target("fresh", TargetKind::Ssh, locator.clone())
                })
                .await,
            &sentence,
            &format!("the locator {locator}"),
        );
    }
    // 4. A taken id, before a taken name.
    constraint_exactly(
        CASE,
        store
            .create_target(NewTarget {
                id: kept.id,
                ..new_target(seed::LOCAL_TARGET_NAME, TargetKind::Ssh, json!({}))
            })
            .await,
        &already_exists("target", kept.id),
        "a taken id with a taken name",
    );
    // 5. A taken name: a created target's, then the local target's.
    constraint_exactly(
        CASE,
        store
            .create_target(new_target("kept", TargetKind::Ssh, json!({})))
            .await,
        &target_name_taken("kept"),
        "a created target's name",
    );
    constraint_exactly(
        CASE,
        store
            .create_target(new_target(
                seed::LOCAL_TARGET_NAME,
                TargetKind::Docker,
                json!({}),
            ))
            .await,
        &target_name_taken(seed::LOCAL_TARGET_NAME),
        "the local target's name",
    );
    assert_eq!(
        store.targets().await.expect(CASE),
        after_kept,
        "{CASE}: no refusal wrote anything"
    );
}

/// MOD-130 M1 T2 (P6, P9): `edit_target` is a compare-and-set on `updated_at`. A rename and a
/// new locator apply and move the token; a spent token is `Stale` with the row as it is; the
/// local target is built in; an unknown id is `NotFound`; and the refusals keep their order: the
/// name and locator before `Stale`, `Stale` before a taken name.
pub(super) async fn edit_target_is_cas_on_updated_at<S: WriteStore>(store: &S) {
    const CASE: &str = "edit_target_is_cas_on_updated_at";
    let created = store
        .create_target(new_target(
            "dev docker",
            TargetKind::Docker,
            json!({"context": "default"}),
        ))
        .await
        .expect(CASE);
    let other = store
        .create_target(new_target("other docker", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);

    let edit = TargetEdit {
        name: Some("build docker".to_owned()),
        locator: Some(json!({"context": "remote", "image": "rust:1.95"})),
    };
    let edited = applied(
        CASE,
        store
            .edit_target(created.id, created.updated_at, edit.clone())
            .await
            .expect(CASE),
    );
    assert_eq!(edited.name, "build docker", "{CASE}: renamed");
    assert_eq!(
        edited.locator,
        json!({"context": "remote", "image": "rust:1.95"}),
        "{CASE}: the locator replaced"
    );
    assert!(
        edited.updated_at > created.updated_at,
        "{CASE}: updated_at moves, as the BEFORE UPDATE trigger moves it"
    );
    assert_eq!(
        Target {
            name: created.name.clone(),
            locator: created.locator.clone(),
            updated_at: created.updated_at,
            ..edited.clone()
        },
        created,
        "{CASE}: no column but the edited ones and updated_at moves"
    );
    assert_eq!(
        store.target(created.id).await.expect(CASE),
        edited,
        "{CASE}: target() reads the edit"
    );

    // A spent token is Stale with the row as it is now, and writes nothing.
    let current = stale(
        CASE,
        store
            .edit_target(created.id, created.updated_at, edit.clone())
            .await
            .expect(CASE),
    );
    assert_eq!(current, edited, "{CASE}: Stale carries the current row");
    // A `None` field keeps its column.
    let renamed = applied(
        CASE,
        store
            .edit_target(
                created.id,
                edited.updated_at,
                TargetEdit {
                    name: Some("dev docker".to_owned()),
                    locator: None,
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (renamed.name.as_str(), &renamed.locator),
        ("dev docker", &edited.locator),
        "{CASE}: a None locator keeps the column"
    );

    // The local target is built in, whatever the token.
    for token in [DateTime::UNIX_EPOCH, renamed.updated_at] {
        constraint_exactly(
            CASE,
            store
                .edit_target(seed::LOCAL_TARGET_ID, token, TargetEdit::default())
                .await,
            &target_built_in(),
            "an edit of the local target",
        );
    }
    let unknown = TargetId::new();
    match store
        .edit_target(unknown, renamed.updated_at, TargetEdit::default())
        .await
    {
        Err(StoreError::NotFound { entity, id }) => {
            assert_eq!((entity, id), ("target", unknown.to_string()), "{CASE}");
        }
        other => panic!("{CASE}: an unknown target is NotFound, got {other:?}"),
    }
    // The name and locator refusals come before Stale.
    constraint_exactly(
        CASE,
        store
            .edit_target(
                created.id,
                created.updated_at,
                TargetEdit {
                    name: Some(" dev".to_owned()),
                    locator: None,
                },
            )
            .await,
        &target_name_refused(" dev"),
        "a bad name under a spent token",
    );
    constraint_exactly(
        CASE,
        store
            .edit_target(
                created.id,
                created.updated_at,
                TargetEdit {
                    name: None,
                    locator: Some(json!({"secret": "x"})),
                },
            )
            .await,
        &target_locator_refused("key `secret` looks like a secret"),
        "a secret locator under a spent token",
    );
    // Stale comes before a taken name.
    let still = stale(
        CASE,
        store
            .edit_target(
                created.id,
                created.updated_at,
                TargetEdit {
                    name: Some("other docker".to_owned()),
                    locator: None,
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(still, renamed, "{CASE}");
    // A name another target holds, the local target's included.
    for taken in [other.name.as_str(), seed::LOCAL_TARGET_NAME] {
        constraint_exactly(
            CASE,
            store
                .edit_target(
                    created.id,
                    renamed.updated_at,
                    TargetEdit {
                        name: Some(taken.to_owned()),
                        locator: None,
                    },
                )
                .await,
            &target_name_taken(taken),
            &format!("a rename to {taken:?}"),
        );
    }
    assert_eq!(
        store.target(created.id).await.expect(CASE),
        renamed,
        "{CASE}: no refusal wrote anything"
    );
    assert_eq!(
        store.target(other.id).await.expect(CASE),
        other,
        "{CASE}: the other target is untouched"
    );
}

/// MOD-44 R1 C-M1: editing a target's locator to a new value clears `probed_at`, `probe_error`
/// and `image_digest` (so the target returns to `Unprepared` until probed again); renaming or
/// passing the unchanged locator keeps them.
pub(super) async fn edit_target_locator_change_clears_probe<S: WriteStore>(store: &S) {
    const CASE: &str = "edit_target_locator_change_clears_probe";
    let mut host_probe = box_probe(ids::BOX, probe_clock(0), Vec::new(), "host");
    host_probe.probed_tags = vec!["docker".to_owned()];
    store.record_box_probe(&host_probe).await.expect(CASE);
    let (target, child) = bound_docker_target(store, CASE, "locator docker").await;
    let initial = applied(
        CASE,
        store
            .edit_target(
                target.id,
                target.updated_at,
                TargetEdit {
                    name: None,
                    locator: Some(json!({"image": "alpine:3.19"})),
                },
            )
            .await
            .expect(CASE),
    );
    let probed_row = store
        .record_target_probe(&probed(
            initial.id,
            child,
            probe_clock(10),
            vec![probed_tool("a", "1.0")],
            "old-img",
        ))
        .await
        .expect(CASE);
    assert!(probed_row.image_digest.is_some());

    // Name-only edit keeps the probe and digest.
    let renamed = applied(
        CASE,
        store
            .edit_target(
                initial.id,
                probed_row.updated_at,
                TargetEdit {
                    name: Some("locator docker renamed".to_owned()),
                    locator: None,
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            renamed.probed_at,
            renamed.probe_error.as_deref(),
            renamed.image_digest.as_deref(),
        ),
        (
            probed_row.probed_at,
            None,
            probed_row.image_digest.as_deref(),
        ),
        "{CASE}: a name-only edit keeps the probe"
    );

    // Passing the same locator keeps the probe and digest.
    let same_locator = applied(
        CASE,
        store
            .edit_target(
                initial.id,
                renamed.updated_at,
                TargetEdit {
                    name: Some("locator docker same".to_owned()),
                    locator: Some(json!({"image": "alpine:3.19"})),
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            same_locator.probed_at,
            same_locator.probe_error.as_deref(),
            same_locator.image_digest.as_deref(),
        ),
        (
            probed_row.probed_at,
            None,
            probed_row.image_digest.as_deref(),
        ),
        "{CASE}: passing an unchanged locator keeps the probe"
    );

    // Changing the locator clears probed_at, probe_error and image_digest.
    let changed = applied(
        CASE,
        store
            .edit_target(
                initial.id,
                same_locator.updated_at,
                TargetEdit {
                    name: None,
                    locator: Some(json!({"image": "alpine:3.20"})),
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            changed.probed_at,
            changed.probe_error.as_deref(),
            changed.image_digest.as_deref(),
        ),
        (None, None, None),
        "{CASE}: changing the locator clears probed_at, probe_error and image_digest"
    );
    assert_eq!(
        (same_locator.probed_by, changed.probed_by),
        (Some(ids::BOX), None),
        "{CASE}: probed_by is kept and cleared with probed_at (MOD-131 M1, P9)"
    );
    assert_eq!(
        store.target(initial.id).await.expect(CASE),
        changed,
        "{CASE}: target() reads the cleared probe columns"
    );
    let child_row = box_record(store, CASE, child).await.row;
    let host_row = box_record(store, CASE, ids::BOX).await.row;
    assert_eq!(
        changed.status_with(TargetKind::ALL, Some(&child_row), Some(&host_row)),
        TargetStatus::Unprepared,
        "{CASE}: the target is Unprepared until re-probed"
    );

    // A target carrying a failed probe (with a stale digest kept from before) also clears all
    // three when its locator changes.
    let re_probed = store
        .record_target_probe(&probed(
            initial.id,
            child,
            probe_clock(20),
            vec![probed_tool("a", "1.1")],
            "re-probed",
        ))
        .await
        .expect(CASE);
    let failed_row = store
        .record_target_probe(&failed(initial.id, probe_clock(30), "daemon down"))
        .await
        .expect(CASE);
    assert_eq!(
        (
            failed_row.probe_error.as_deref(),
            failed_row.image_digest.as_deref(),
        ),
        (Some("daemon down"), re_probed.image_digest.as_deref())
    );
    let cleared = applied(
        CASE,
        store
            .edit_target(
                initial.id,
                failed_row.updated_at,
                TargetEdit {
                    name: None,
                    locator: Some(json!({"image": "alpine:3.21"})),
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            cleared.probed_at,
            cleared.probe_error.as_deref(),
            cleared.image_digest.as_deref(),
        ),
        (None, None, None),
        "{CASE}: changing the locator after a failed probe clears error, probed_at and kept digest"
    );
}

/// MOD-130 M1 T2 (P4, P5, P9, blueprint B3, B4, B10): `attach_child_box` registers a container
/// under the fixture machine with the parent's user and nothing probed, and binds the target; a
/// repeat answers the same pair and writes nothing. Each refusal fires in its order and writes
/// nothing; an `ssh_docker` target takes no container here (MOD-131 M3 F3: its container is
/// bound with its remote machine, `bind_remote_container`). The retired refusal waits for retire.
pub(super) async fn attach_child_box_creates_reuses_and_refuses<S: WriteStore>(store: &S) {
    const CASE: &str = "attach_child_box_creates_reuses_and_refuses";
    let machine = fixture_box_row(store, CASE).await;
    let remote = store
        .create_target(new_target(
            "remote docker",
            TargetKind::SshDocker,
            json!({"host": "build"}),
        ))
        .await
        .expect(CASE);
    let docker = store
        .create_target(new_target("dev docker", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    let spare = store
        .create_target(new_target("spare docker", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    let ssh = store
        .create_target(new_target("build ssh", TargetKind::Ssh, json!({})))
        .await
        .expect(CASE);
    let child = BoxId::new();
    let attach = |id: BoxId, parent: BoxId, target: TargetId| NewChildBox {
        id,
        parent,
        hostname: "dev-rust".to_owned(),
        target,
    };

    let first = store
        .attach_child_box(attach(child, ids::BOX, docker.id))
        .await
        .expect(CASE);
    let row = &first.child;
    assert_eq!(row.id, child, "{CASE}");
    assert_eq!(
        row.kind,
        BoxKind::Container,
        "{CASE}: a child is a container"
    );
    assert_eq!(
        row.parent_box_id,
        Some(ids::BOX),
        "{CASE}: under its parent"
    );
    assert_eq!(
        row.user_id, machine.user_id,
        "{CASE}: the parent's user (P5)"
    );
    assert_eq!(row.hostname, "dev-rust", "{CASE}: the caller's hostname");
    assert_eq!(
        row.os_family, None,
        "{CASE}: no OS until the first probe (P5)"
    );
    assert_eq!(
        (
            row.os_version.as_str(),
            row.arch.as_str(),
            row.htui_version.as_str()
        ),
        ("", "", ""),
        "{CASE}: nothing probed (P5)"
    );
    assert!(
        row.probed_tags.is_empty() && row.declared_tags.is_empty(),
        "{CASE}: no tags (P5)"
    );
    assert_eq!(row.edit_version, 0, "{CASE}: never edited");
    assert_eq!(row.last_probed_at, None, "{CASE}: never probed");
    assert_eq!(
        first.target.box_id,
        Some(child),
        "{CASE}: the target is bound to the child"
    );
    assert_eq!(
        Target {
            box_id: None,
            updated_at: docker.updated_at,
            ..first.target.clone()
        },
        docker,
        "{CASE}: binding moves box_id and updated_at only"
    );
    assert_eq!(
        store.target(docker.id).await.expect(CASE),
        first.target,
        "{CASE}: target() reads the binding"
    );
    let listed = store.boxes().await.expect(CASE);
    assert_eq!(
        listed
            .iter()
            .find(|record| record.row.id == child)
            .map(|record| &record.row),
        Some(&first.child),
        "{CASE}: boxes() lists the child as written"
    );

    // A repeat answers the same pair and writes nothing.
    let again = store
        .attach_child_box(attach(child, ids::BOX, docker.id))
        .await
        .expect(CASE);
    assert_eq!(again, first, "{CASE}: a repeat answers the same pair");
    assert_eq!(
        store.target(docker.id).await.expect(CASE).updated_at,
        first.target.updated_at,
        "{CASE}: a repeat does not move updated_at"
    );

    // 0. A blank hostname or a NUL in it, before the target is read.
    let unknown_target = TargetId::new();
    for (hostname, sentence) in [
        ("", box_hostname_is_blank()),
        ("  ", box_hostname_is_blank()),
        ("dev\u{0}", has_nul("box.hostname")),
    ] {
        constraint_exactly(
            CASE,
            store
                .attach_child_box(NewChildBox {
                    hostname: hostname.to_owned(),
                    ..attach(BoxId::new(), ids::BOX, unknown_target)
                })
                .await,
            &sentence,
            &format!("the hostname {hostname:?}"),
        );
    }
    // 1. An unknown target.
    match store
        .attach_child_box(attach(BoxId::new(), BoxId::new(), unknown_target))
        .await
    {
        Err(StoreError::NotFound { entity, id }) => {
            assert_eq!(
                (entity, id),
                ("target", unknown_target.to_string()),
                "{CASE}"
            );
        }
        other => panic!("{CASE}: an unknown target is NotFound, got {other:?}"),
    }
    // 3. A kind that takes no container, before the parent is read.
    constraint_exactly(
        CASE,
        store
            .attach_child_box(attach(BoxId::new(), BoxId::new(), ssh.id))
            .await,
        &target_takes_no_container(&ssh.name, TargetKind::Ssh),
        "an ssh target",
    );
    constraint_exactly(
        CASE,
        store
            .attach_child_box(attach(BoxId::new(), ids::BOX, seed::LOCAL_TARGET_ID))
            .await,
        &target_takes_no_container(seed::LOCAL_TARGET_NAME, TargetKind::Local),
        "the local target",
    );
    constraint_exactly(
        CASE,
        store
            .attach_child_box(attach(BoxId::new(), ids::BOX, remote.id))
            .await,
        &target_takes_no_container(&remote.name, TargetKind::SshDocker),
        "an ssh_docker target, under a machine of this user",
    );
    // 4. An unknown parent.
    let nowhere = BoxId::new();
    constraint_exactly(
        CASE,
        store
            .attach_child_box(attach(BoxId::new(), nowhere, spare.id))
            .await,
        &references_no_row("box.parent_box_id", nowhere, "box"),
        "an unknown parent",
    );
    // 5. A container parent.
    constraint_exactly(
        CASE,
        store
            .attach_child_box(attach(BoxId::new(), child, spare.id))
            .await,
        &child_box_needs_a_machine(child),
        "a container parent",
    );
    // 6. A stored id that is not a container of the parent: here the machine itself.
    constraint_exactly(
        CASE,
        store
            .attach_child_box(attach(ids::BOX, ids::BOX, spare.id))
            .await,
        &box_not_a_child_of(ids::BOX, ids::BOX),
        "the machine as its own child",
    );
    // 7. A child another target is bound to.
    constraint_exactly(
        CASE,
        store
            .attach_child_box(attach(child, ids::BOX, spare.id))
            .await,
        &box_bound_to_other_target(child, &docker.name),
        "a child bound to another target",
    );
    // 8. A target bound to another box.
    constraint_exactly(
        CASE,
        store
            .attach_child_box(attach(BoxId::new(), ids::BOX, docker.id))
            .await,
        &target_bound_elsewhere(&docker.name, child),
        "a target bound to another child",
    );
    assert_eq!(
        store.boxes().await.expect(CASE),
        listed,
        "{CASE}: no refusal wrote a box"
    );
    for row in [&first.target, &spare, &ssh, &remote] {
        assert_eq!(
            &store.target(row.id).await.expect(CASE),
            row,
            "{CASE}: no refusal wrote {}",
            row.name
        );
    }
}

// ---- MOD-47 M3: the enrolled target is runnable ---------------------------------------------------

/// An enrolled worker minted as the fixture box's user through
/// [`ServerStore::redeem_enrolment_token`] (MOD-47 M1): a `machine` box with its own bound
/// `enrolled` target, which no `WriteStore` verb can bind. `hostname` names the box and its target.
async fn enrol_worker<S: WriteStore + ServerStore>(
    store: &S,
    case: &str,
    hostname: &str,
) -> EnrolledWorker {
    let actor = box_record(store, case, ids::BOX).await.row.user_id;
    let token_hash = crate::prompt::digest::sha256_hex(&format!("token of {hostname}"));
    store
        .create_enrolment_token(NewEnrolmentToken {
            id: EnrolmentTokenId::new(),
            token_hash: token_hash.clone(),
            label: hostname.to_owned(),
            expires_at: Utc::now() + TimeDelta::hours(1),
            created_by: actor,
        })
        .await
        .expect(case);
    store
        .redeem_enrolment_token(EnrolWorkerRequest {
            token_hash,
            worker_key_hash: crate::prompt::digest::sha256_hex(&format!("key of {hostname}")),
            hostname: hostname.to_owned(),
            os_family: OsFamily::Linux,
            os_version: "24.04".to_owned(),
            arch: "x86_64".to_owned(),
            cpu: "x86_64".to_owned(),
            ram_mb: Some(16_384),
            gpu_present: false,
            gpu_vendor: None,
            htui_version: "0.2.0".to_owned(),
            target_name: None,
            machine_fingerprint: None,
        })
        .await
        .expect(case)
}

/// MOD-47 M3 (D6): `box_target` of an enrolled box answers that box's `enrolled` target, bound to
/// it, and creates nothing (no `local` target on a worker box), however often it is asked. A
/// retired enrolled target is no answer: the box then gets a `local` target as any machine does.
pub(super) async fn box_target_of_an_enrolled_box_is_its_enrolled_target<
    S: WriteStore + ServerStore,
>(
    store: &S,
) {
    const CASE: &str = "box_target_of_an_enrolled_box_is_its_enrolled_target";
    let worker = enrol_worker(store, CASE, "m47-pick").await;
    let before = store.targets().await.expect(CASE);
    let enrolled = WriteStore::box_target(store, worker.box_id)
        .await
        .expect(CASE);
    assert_eq!(
        (enrolled.id, enrolled.kind, enrolled.box_id),
        (worker.target_id, TargetKind::Enrolled, Some(worker.box_id)),
        "{CASE}: the enrolled target the redeem minted"
    );
    assert_eq!(
        WriteStore::box_target(store, worker.box_id)
            .await
            .expect(CASE),
        enrolled,
        "{CASE}: asked again, the same row"
    );
    assert_eq!(
        store.targets().await.expect(CASE),
        before,
        "{CASE}: nothing is created for an enrolled box"
    );

    let retired = store
        .retire_target(enrolled.id, enrolled.updated_at)
        .await
        .expect(CASE);
    assert!(
        matches!(retired, CasOutcome::Applied(_)),
        "{CASE}: the retire applies, got {retired:?}"
    );
    let local = WriteStore::box_target(store, worker.box_id)
        .await
        .expect(CASE);
    assert_eq!(
        (local.kind, local.box_id),
        (TargetKind::Local, Some(worker.box_id)),
        "{CASE}: a retired enrolled target falls back to a local one"
    );
    assert_ne!(local.id, enrolled.id, "{CASE}: a new row");
    assert_eq!(
        WriteStore::box_target(store, worker.box_id)
            .await
            .expect(CASE),
        local,
        "{CASE}: and that one is then the answer"
    );
}

/// MOD-47 M3 (D4, D6): `box_choices` lists an enrolled box (a `machine`) but never asks it for a
/// checkout, though the item's primary repo has none there: its worker clones the repo itself.
pub(super) async fn box_choices_does_not_ask_an_enrolled_box_for_checkouts<
    S: WriteStore + ServerStore,
>(
    store: &S,
) {
    const CASE: &str = "box_choices_does_not_ask_an_enrolled_box_for_checkouts";
    let worker = enrol_worker(store, CASE, "m47-choices").await;
    store
        .create_repo(new_repo(ids::PROJECT_HTUI, "m47-choices-core", true))
        .await
        .expect(CASE);
    let item = mint_tagged(CASE, store, "needs a checkout somewhere", &[]).await;
    let choices = store.box_choices(item).await.expect(CASE);
    let enrolled = choices
        .boxes
        .iter()
        .find(|choice| choice.box_id == worker.box_id)
        .unwrap_or_else(|| panic!("{CASE}: the enrolled box is a choice"));
    assert_eq!(
        enrolled.no_checkout,
        Vec::<String>::new(),
        "{CASE}: an enrolled box is not asked for a checkout"
    );
    assert_eq!(enrolled.hostname, "m47-choices", "{CASE}: its hostname");
}

/// MOD-47 M3 (D5): a `Probed` outcome on an enrolled target makes it `Ready` (no docker tag is
/// asked), a second one replaces `probed_at`, and a `Failed` one makes it `Unreachable` (the
/// shape a revoke leaves it in).
pub(super) async fn record_target_probe_on_an_enrolled_target_makes_it_ready<
    S: WriteStore + ServerStore,
>(
    store: &S,
) {
    const CASE: &str = "record_target_probe_on_an_enrolled_target_makes_it_ready";
    let worker = enrol_worker(store, CASE, "m47-probe").await;
    let status_of = async |target: &Target| {
        let row = box_record(store, CASE, worker.box_id).await.row;
        target.status(Some(&row), None)
    };
    let target = store.target(worker.target_id).await.expect(CASE);
    assert_eq!(
        status_of(&target).await,
        TargetStatus::Unprepared,
        "{CASE}: never probed"
    );

    let (at1, at2, at3) = (probe_clock(10), probe_clock(20), probe_clock(30));
    let by_worker = |mut probe: TargetProbe| {
        probe.by = worker.box_id;
        probe
    };
    let first = store
        .record_target_probe(&by_worker(probed(
            target.id,
            worker.box_id,
            at1,
            vec![probed_tool("git", "2.50")],
            "one",
        )))
        .await
        .expect(CASE);
    assert_eq!(
        (
            first.probed_at,
            first.probed_by,
            first.probe_error.as_deref()
        ),
        (Some(at1), Some(worker.box_id), None),
        "{CASE}: the first probe's instant, by the worker"
    );
    assert_eq!(
        status_of(&first).await,
        TargetStatus::Ready,
        "{CASE}: probed is ready"
    );

    let second = store
        .record_target_probe(&by_worker(probed(
            target.id,
            worker.box_id,
            at2,
            vec![probed_tool("git", "2.51")],
            "two",
        )))
        .await
        .expect(CASE);
    assert_eq!(
        second.probed_at,
        Some(at2),
        "{CASE}: a second probe replaces probed_at"
    );
    assert_eq!(status_of(&second).await, TargetStatus::Ready, "{CASE}");

    let down = store
        .record_target_probe(&by_worker(failed(
            target.id,
            at3,
            "worker credential revoked",
        )))
        .await
        .expect(CASE);
    assert_eq!(
        (down.probed_at, down.probe_error.as_deref()),
        (Some(at3), Some("worker credential revoked")),
        "{CASE}: a failure is stored"
    );
    assert_eq!(
        status_of(&down).await,
        TargetStatus::Unreachable,
        "{CASE}: a probe error reads unreachable"
    );
    assert_eq!(
        store.target(target.id).await.expect(CASE),
        down,
        "{CASE}: the answer is the target as stored"
    );
}

/// MOD-47 M3 (D6): `local_target` of an enrolled box answers its `enrolled` target, never a
/// `local` one, and a box with neither answers `None` without creating one (this fixture box).
pub(super) async fn local_target_answers_an_enrolled_boxs_enrolled_target<
    S: WriteStore + WorkerStore + ServerStore,
>(
    store: &S,
) {
    const CASE: &str = "local_target_answers_an_enrolled_boxs_enrolled_target";
    let worker = enrol_worker(store, CASE, "m47-local").await;
    let before = store.targets().await.expect(CASE);
    let answered = WorkerStore::local_target(store, worker.box_id)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: an enrolled box has a target"));
    assert_eq!(
        (answered.id, answered.kind),
        (worker.target_id, TargetKind::Enrolled),
        "{CASE}: its enrolled target"
    );
    assert_eq!(
        store.targets().await.expect(CASE),
        before,
        "{CASE}: a read creates nothing"
    );
    assert_eq!(
        WorkerStore::local_target(store, BoxId::new())
            .await
            .expect(CASE),
        None,
        "{CASE}: an unknown box has no target"
    );
}
