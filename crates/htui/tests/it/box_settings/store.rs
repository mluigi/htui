//! The `store` topic of `box_settings`.

use super::*;

/// D45: the read lists the demo box, marks it as this box, and carries the seed's spec view.
#[tokio::test]
async fn boxes_lists_the_demo_box_as_this_box() {
    let snapshot = boxes(serve(&demo(), &StoreRequest::Boxes).await);

    assert_eq!(snapshot.this_box, Some(ids::BOX));
    assert_eq!(snapshot.boxes.len(), 1, "one box: {:?}", snapshot.boxes);
    let record = &snapshot.boxes[0];
    assert_eq!(record.row.id, ids::BOX);
    assert_eq!(record.row.hostname, "DESKTOP-HTUI");
    assert_eq!(record.row.edit_version, 0);
    assert_eq!(
        record.tools.len(),
        4,
        "the fixture's four tools: {:?}",
        record.tools
    );

    assert_eq!(snapshot.spec, spec_view(None));
    assert!(!snapshot.spec.overlay);
    assert_eq!(snapshot.spec.error, None);
    assert_eq!(snapshot.spec.digest, spec::digest(spec::seed()));
}

/// MOD-131 P12, R1 (F3): a remote box is named by its ssh target, and by `<name> (retired)`
/// once the target is retired: the box stays listed, its target no longer offered.
#[tokio::test]
async fn a_remote_box_is_named_by_its_ssh_target_retired_or_not() {
    use htui_core::model::{NewRemoteBox, NewTarget, OsFamily, TargetId, TargetKind};
    use htui_core::store::{ReadStore as _, WriteStore as _};

    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let target = store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "devbox".to_owned(),
            kind: TargetKind::Ssh,
            locator: json!({ "host": "devbox" }),
        })
        .await
        .expect("an ssh target");
    let remote = store
        .bind_remote_box(NewRemoteBox {
            id: BoxId::new(),
            owner: ids::BOX,
            hostname: "dev-remote".to_owned(),
            os_family: OsFamily::Linux,
            target: target.id,
        })
        .await
        .expect("bound")
        .child
        .id;
    let snapshot = boxes(serve(&backend, &StoreRequest::Boxes).await);
    assert_eq!(
        snapshot.remote,
        [(remote, TargetKind::Ssh, "devbox".to_owned())]
    );

    let bound = store.target(target.id).await.expect("the target");
    store
        .retire_target(target.id, bound.updated_at)
        .await
        .expect("retired");
    let snapshot = boxes(serve(&backend, &StoreRequest::Boxes).await);
    assert_eq!(
        snapshot.remote,
        [(remote, TargetKind::Ssh, "devbox (retired)".to_owned())]
    );
    assert!(
        snapshot.boxes.iter().any(|record| record.row.id == remote),
        "the remote box stays listed"
    );
}

/// MOD-131 M3 P46: the machine under an ssh_docker target's container is a remote box named by
/// that target (its container is not: it is a container, not a machine no htui runs on); the
/// detail reads `machine · remote · ssh_docker target <name>`, and a run is never offered it.
#[tokio::test]
async fn an_ssh_docker_targets_machine_is_a_remote_box() {
    use htui_core::model::{NewRemoteContainer, NewTarget, OsFamily, TargetId, TargetKind};
    use htui_core::store::WriteStore as _;

    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let target = store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "remote-dev".to_owned(),
            kind: TargetKind::SshDocker,
            locator: json!({ "host": "devbox", "image": "img:1" }),
        })
        .await
        .expect("an ssh_docker target");
    let (machine, container) = (BoxId::new(), BoxId::new());
    store
        .bind_remote_container(NewRemoteContainer {
            machine,
            container,
            owner: ids::BOX,
            hostname: "dev-machine".to_owned(),
            os_family: OsFamily::Linux,
            arch: std::env::consts::ARCH.to_owned(),
            container_hostname: "remote-dev".to_owned(),
            target: target.id,
        })
        .await
        .expect("bound");
    let snapshot = boxes(serve(&backend, &StoreRequest::Boxes).await);
    assert_eq!(
        snapshot.remote,
        [(machine, TargetKind::SshDocker, "remote-dev".to_owned())]
    );

    let reply = serve(
        &backend,
        &StoreRequest::RunOnChoices {
            item: ids::HTUI_ANA_1,
        },
    )
    .await;
    let StoreReply::RunOnChoices { choices, .. } = reply else {
        panic!("the choices answer: {reply:?}");
    };
    assert!(
        choices
            .boxes
            .iter()
            .all(|choice| choice.box_id != machine && choice.box_id != container),
        "{choices:?}"
    );

    // The section's detail, the machine selected.
    let (bench, mut section) = bench_with(&snapshot).await;
    let at = snapshot
        .boxes
        .iter()
        .position(|record| record.row.id == machine)
        .expect("the machine is listed");
    for _ in 0..snapshot.boxes.len() {
        bench.key(&mut section, "k");
    }
    for _ in 0..at {
        bench.key(&mut section, "j");
    }
    let frame = bench.render_section(&section, 100);
    let flat = frame.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("machine \u{b7} remote \u{b7} ssh_docker target remote-dev"),
        "{frame}"
    );
}

/// D45: every box of this user, in id order, and `this_box` still names the fixture's.
#[tokio::test]
async fn boxes_lists_every_box_of_this_user_by_id() {
    let snapshot = boxes(serve(&Backend::memory(two_boxes()), &StoreRequest::Boxes).await);

    let hostnames: Vec<&str> = snapshot
        .boxes
        .iter()
        .map(|record| record.row.hostname.as_str())
        .collect();
    assert_eq!(hostnames, ["SECOND-BOX", "DESKTOP-HTUI"]);
    assert_eq!(snapshot.this_box, Some(ids::BOX));
}

/// D46: an applied edit answers the fresh snapshot, tags canonical, the token spent once.
#[tokio::test]
async fn edit_box_applied_answers_the_fresh_snapshot() {
    let snapshot = boxes(serve(&demo(), &edit(ids::BOX, 0, Some(&["vulkan", "gpu"]), None)).await);

    let row = &record(&snapshot, ids::BOX).row;
    assert_eq!(row.declared_tags, ["gpu", "vulkan"]);
    assert_eq!(row.edit_version, 1);
    assert_eq!(row.quirks, "", "only the edited field moves");
}

/// D46, D48: a spent token answers `BoxesStale` with the row as the first edit left it.
#[tokio::test]
async fn edit_box_with_a_spent_token_answers_boxes_stale_and_writes_nothing() {
    let backend = demo();
    boxes(serve(&backend, &edit(ids::BOX, 0, Some(&["gpu"]), None)).await);

    let snapshot = stale(serve(&backend, &edit(ids::BOX, 0, Some(&["cuda", "rocm"]), None)).await);

    let row = &record(&snapshot, ids::BOX).row;
    assert_eq!(row.declared_tags, ["gpu"], "the second edit wrote nothing");
    assert_eq!(row.edit_version, 1);
}

/// D45: a box that vanished under an open editor reaches the section as a snapshot without it.
#[tokio::test]
async fn edit_box_on_a_vanished_box_answers_boxes_stale_without_it() {
    let gone = BoxId::new();
    let snapshot = stale(serve(&demo(), &edit(gone, 0, Some(&["gpu"]), None)).await);

    assert!(
        snapshot.boxes.iter().all(|record| record.row.id != gone),
        "the vanished box is not listed: {:?}",
        snapshot.boxes
    );
    assert!(
        snapshot
            .boxes
            .iter()
            .any(|record| record.row.id == ids::BOX),
        "the demo box still is: {:?}",
        snapshot.boxes
    );
}

/// D42, D55: a refused tag is `Failed` under `edit_box` with the store's sentence, and nothing is
/// written.
#[tokio::test]
async fn edit_box_with_an_invalid_tag_is_failed_with_the_sentence() {
    let backend = demo();
    let (request, message) =
        refusal(serve(&backend, &edit(ids::BOX, 0, Some(&["GPU"]), None)).await);

    assert_eq!(request, "edit_box");
    let sentence = canonical_declared_tags(&["GPU".to_owned()]).unwrap_err();
    assert!(
        message.contains(&sentence),
        "the tag rule's own sentence: {message}"
    );

    let snapshot = boxes(serve(&backend, &StoreRequest::Boxes).await);
    assert_eq!(record(&snapshot, ids::BOX).row.edit_version, 0);
}

/// D45, D51: a stored, accepted overlay is in force and moves the digest; a stored, refused one is
/// named and leaves the seed's digest.
#[tokio::test]
async fn the_spec_view_names_a_stored_overlay_and_an_ignored_one() {
    let terraform = terraform_spec();
    let store = MemStore::demo();
    store.set_app_setting(spec::SETTING_KEY, terraform.clone());
    let accepted = boxes(serve(&Backend::memory(store), &StoreRequest::Boxes).await).spec;

    assert!(accepted.overlay);
    assert_eq!(accepted.error, None);
    assert_eq!(
        accepted.digest,
        spec::effective(spec::seed(), Some(&terraform)).digest
    );
    assert_ne!(accepted.digest, spec::digest(spec::seed()));
    assert_eq!(
        accepted.stored.map(|row| row.value),
        Some(Some(terraform)),
        "MOD-51 D5: the view carries the row it was computed from"
    );

    let store = MemStore::demo();
    store.set_app_setting(spec::SETTING_KEY, json!(42));
    let ignored = boxes(serve(&Backend::memory(store), &StoreRequest::Boxes).await).spec;

    assert!(!ignored.overlay);
    let error = ignored.error.expect("an ignored overlay says why");
    assert!(
        error.starts_with(spec::SPEC_IGNORED),
        "the probe's own prefix: {error}"
    );
    assert_eq!(ignored.digest, spec::digest(spec::seed()));
    assert_eq!(
        ignored.stored.map(|row| row.value),
        Some(Some(json!(42))),
        "MOD-51 D5, R-6: an ignored overlay still carries its row"
    );
}

/// MOD-51 D4, D5: an applied save answers `Boxes` with the overlay in force, its digest the
/// checker's, and the row with its token; a plain read afterwards carries the same row.
#[tokio::test]
async fn set_probe_spec_applied_answers_boxes_with_the_overlay_in_force() {
    let backend = demo();
    let snapshot = boxes(serve(&backend, &set_spec(Some(terraform_spec()), None)).await);

    assert!(snapshot.spec.overlay, "the overlay is in force");
    assert_eq!(snapshot.spec.error, None);
    assert_eq!(
        snapshot.spec.digest,
        spec::check(&terraform_spec()).expect("the terraform overlay is accepted")
    );
    assert_ne!(snapshot.spec.digest, spec::digest(spec::seed()));
    assert_eq!(
        snapshot.spec.stored.as_ref().map(|row| &row.value),
        Some(&Some(terraform_spec()))
    );

    let read = boxes(serve(&backend, &StoreRequest::Boxes).await);
    assert_eq!(
        read.spec.stored, snapshot.spec.stored,
        "the same row, the same token"
    );
}

/// MOD-51 D2, D4: a spent token answers `BoxesStale` with the row as the first save left it, and
/// so does an insert (`expected: None`) over a row that exists.
#[tokio::test]
async fn set_probe_spec_with_a_spent_token_answers_boxes_stale_and_writes_nothing() {
    let backend = demo();
    let cmake = json!({ "tools": { "cmake": { "disabled": true } } });
    let inserted = boxes(serve(&backend, &set_spec(Some(terraform_spec()), None)).await);
    let t1 = spec_token(&inserted);
    let updated = boxes(serve(&backend, &set_spec(Some(cmake.clone()), Some(t1))).await);
    let t2 = spec_token(&updated);

    let again = stale(serve(&backend, &set_spec(Some(json!({})), Some(t1))).await);
    assert_eq!(
        again.spec.stored.as_ref().map(|row| &row.value),
        Some(&Some(cmake.clone())),
        "the spent token wrote nothing"
    );
    assert_eq!(spec_token(&again), t2, "the token the first update left");

    let insert = stale(serve(&backend, &set_spec(Some(json!({})), None)).await);
    assert_eq!(
        insert.spec.stored.as_ref().map(|row| &row.value),
        Some(&Some(cmake)),
        "an insert over a row never overwrites it"
    );
}

/// MOD-51 D3, F-8: an overlay the probe would ignore is refused before the store, under the
/// request's own name, with the probe's own fault sentence after `SPEC_REFUSED`; nothing is
/// written. Through `store_worker::serve` the sentence follows the `Constraint` prefix; one layer
/// down, `box_settings::serve` answers the `Constraint` itself.
#[tokio::test]
async fn a_refused_overlay_is_failed_with_the_probe_s_sentence_and_nothing_is_written() {
    let backend = demo();
    let bad = json!({ "tools": { "x": { "kind": "path", "names": ["bin/x"] } } });
    let fault = spec::check(&bad).expect_err("a non-bare tool name is refused");

    let (request, message) = refusal(serve(&backend, &set_spec(Some(bad.clone()), None)).await);
    assert_eq!(request, "set_probe_spec");
    assert!(
        message.contains(&format!("{}: {fault}", spec::SPEC_REFUSED)),
        "the probe's own sentence after the refusal prefix: {message}"
    );

    let (request, message) = refusal(serve(&backend, &set_spec(Some(json!(42)), None)).await);
    assert_eq!(request, "set_probe_spec");
    assert!(
        message.contains("box_probe_spec refused: the value is not a JSON object"),
        "a non-object is the probe's refusal too: {message}"
    );

    let read = boxes(serve(&backend, &StoreRequest::Boxes).await);
    assert_eq!(read.spec.stored, None, "nothing was written");

    match box_settings::serve(&backend, &set_spec(Some(bad), None)).await {
        Err(StoreError::Constraint(sentence)) => assert!(
            sentence.starts_with("box_probe_spec refused: "),
            "the refusal starts with SPEC_REFUSED: {sentence}"
        ),
        other => panic!("expected a constraint: {other:?}"),
    }
}

/// MOD-51 D2, D4: a clear under the token answers `Boxes` with no stored row and the seed's spec.
#[tokio::test]
async fn clearing_under_the_token_answers_boxes_with_no_stored_overlay() {
    let backend = demo();
    let inserted = boxes(serve(&backend, &set_spec(Some(terraform_spec()), None)).await);

    let cleared = boxes(serve(&backend, &set_spec(None, Some(spec_token(&inserted)))).await);
    assert_eq!(cleared.spec.stored, None);
    assert!(!cleared.spec.overlay);
    assert_eq!(cleared.spec.error, None);
    assert_eq!(cleared.spec.digest, spec::digest(spec::seed()));
}

/// MOD-51 D2, D4, review LOW-2: an update under the token of a row cleared meanwhile answers
/// `BoxesStale` with no stored row, so the editor retries as an insert; nothing is written.
#[tokio::test]
async fn set_probe_spec_on_a_vanished_row_answers_boxes_stale_with_no_stored_overlay() {
    let backend = demo();
    let inserted = boxes(serve(&backend, &set_spec(Some(terraform_spec()), None)).await);
    let token = spec_token(&inserted);
    let cleared = boxes(serve(&backend, &set_spec(None, Some(token))).await);
    assert_eq!(cleared.spec.stored, None);

    let snapshot = stale(serve(&backend, &set_spec(Some(json!({})), Some(token))).await);
    assert_eq!(snapshot.spec.stored, None, "the row is gone");
    assert!(!snapshot.spec.overlay);

    let read = boxes(serve(&backend, &StoreRequest::Boxes).await);
    assert_eq!(read.spec.stored, None, "nothing was written");
}

/// MOD-51 D2: a clear with no token is the store's `Constraint`, bubbled to `Failed` under the
/// request's name (the checker has nothing to check in a clear).
#[tokio::test]
async fn a_clear_without_a_token_is_failed_by_the_store() {
    let (request, message) = refusal(serve(&demo(), &set_spec(None, None)).await);

    assert_eq!(request, "set_probe_spec");
    assert!(
        message.contains(BOX_PROBE_SPEC_CLEAR_NEEDS_A_TOKEN),
        "the store's own sentence: {message}"
    );
}

/// MOD-51 R-6: a stored overlay the probe ignores still carries its row and token, so the editor
/// can clear it; storing it again is refused.
#[tokio::test]
async fn a_stored_overlay_the_probe_ignores_carries_its_token_and_clears() {
    let store = MemStore::demo();
    store.set_app_setting(spec::SETTING_KEY, json!(42));
    let backend = Backend::memory(store);

    let snapshot = boxes(serve(&backend, &StoreRequest::Boxes).await);
    assert_eq!(
        snapshot.spec.stored.as_ref().map(|row| &row.value),
        Some(&Some(json!(42)))
    );
    assert!(!snapshot.spec.overlay);
    let error = snapshot
        .spec
        .error
        .clone()
        .expect("an ignored overlay says why");
    assert!(
        error.starts_with(spec::SPEC_IGNORED),
        "the probe's own prefix: {error}"
    );

    let cleared = boxes(serve(&backend, &set_spec(None, Some(spec_token(&snapshot)))).await);
    assert_eq!(
        cleared.spec.stored, None,
        "clearing an ignored overlay is accepted"
    );

    let (request, message) = refusal(serve(&backend, &set_spec(Some(json!(42)), None)).await);
    assert_eq!(request, "set_probe_spec");
    assert!(
        message.contains(spec::SPEC_REFUSED),
        "storing it back is refused: {message}"
    );
}

/// A `SetBoxLogLevel` request (MOD-122 M2 D11).
fn set_level(box_id: BoxId, level: LogShipLevel) -> StoreRequest {
    StoreRequest::SetBoxLogLevel { box_id, level }
}

/// MOD-122 M2 D7, F9: an applied level answers `Boxes` with the key written beside every other
/// key of the blob, and the box's `edit_version` untouched (last write wins, no token).
#[tokio::test]
async fn set_box_log_level_applied_answers_boxes_and_keeps_the_other_keys() {
    let second = BoxId::from_uuid(Uuid::from_u128(1));
    let backend = Backend::memory(two_boxes_one_worker());

    let snapshot = boxes(serve(&backend, &set_level(second, LogShipLevel::Debug)).await);

    let row = &record(&snapshot, second).row;
    assert_eq!(
        row.settings,
        json!({ "max_concurrent_items": 2, "executor": "worker", "log_level": "debug" })
    );
    assert_eq!(row.edit_version, 0, "a level is not a compare-and-set edit");
    assert_eq!(LogShipLevel::of(&row.settings), LogShipLevel::Debug);
    let other = &record(&snapshot, ids::BOX).row;
    assert_eq!(
        LogShipLevel::of(&other.settings),
        LogShipLevel::Warn,
        "only the named box moves"
    );
}

/// MOD-122 M2 F9: a box gone under the section answers `BoxesStale` without it, the `EditBox`
/// `NotFound` rule.
#[tokio::test]
async fn set_box_log_level_on_a_vanished_box_answers_boxes_stale_without_it() {
    let gone = BoxId::new();
    let snapshot = stale(serve(&demo(), &set_level(gone, LogShipLevel::Info)).await);

    assert!(
        snapshot.boxes.iter().all(|record| record.row.id != gone),
        "the vanished box is not listed: {:?}",
        snapshot.boxes
    );
    assert!(
        snapshot
            .boxes
            .iter()
            .any(|record| record.row.id == ids::BOX),
        "the demo box still is: {:?}",
        snapshot.boxes
    );
}

/// Offline, all four are refused by their own names with MOD-25's sentence: `Backend::writer()`
/// is `None`, so `serve` never reaches the seam (nor, for `SetProbeSpec`, the checker: the overlay
/// sent is one the checker refuses, review LOW-3), the read included. The length assertion keeps
/// the `zip` from dropping a request (MOD-51 F-7).
#[tokio::test]
async fn offline_every_box_request_is_refused_with_the_database_sentence() {
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = CacheStore::open(
        root.path(),
        "box-settings-offline",
        PgStore::schema_version(),
    )
    .await
    .expect("a fresh mirror");
    let backend = Backend::Offline {
        cache,
        since: Some(Utc::now()),
    };

    let requests = [
        StoreRequest::Boxes,
        edit(ids::BOX, 0, Some(&["gpu"]), None),
        set_spec(Some(json!({ "nope": 1 })), None),
        set_level(ids::BOX, LogShipLevel::Debug),
    ];
    assert!(
        spec::check(&json!({ "nope": 1 })).is_err(),
        "the overlay sent offline is one the checker refuses"
    );
    assert_eq!(requests.len(), REQUEST_NAMES.len(), "one request per name");
    for (request, name) in requests.into_iter().zip(REQUEST_NAMES) {
        let (refused, message) = refusal(serve(&backend, &request).await);
        assert_eq!(refused, name);
        assert!(
            message.contains(DATABASE_UNREACHABLE),
            "`{name}` is refused with MOD-25's sentence: {message}"
        );
        assert!(
            !message.contains(spec::SPEC_REFUSED),
            "`{name}` is refused offline before the checker: {message}"
        );
    }
}

/// `box_settings::serve` is reachable only through `try_serve`'s or-ed pattern, so a request from
/// anywhere else is told which one it sent rather than panicking.
#[tokio::test]
async fn a_request_from_elsewhere_is_named_not_panicked() {
    let err = box_settings::serve(&demo(), &StoreRequest::BoxInfo)
        .await
        .expect_err("a box info request is not this module's");

    match err {
        StoreError::Backend(message) => assert!(
            message.contains("box_info"),
            "the refusal names the request: {message}"
        ),
        other => panic!("expected a backend refusal: {other:?}"),
    }
}
