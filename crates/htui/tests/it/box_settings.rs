//! `Settings > Boxes`, from the worker side out (MOD-7 milestone 2, D45, D46).
//!
//! The worker half drives `htui::store_worker::serve` directly over a `Backend`, exactly as
//! `tests/prompt_settings.rs` does: one request in, one reply out, no channels and no shell. The
//! section half is milestone 2's task 4 and follows it below, MOD-51's probe spec editor (D6)
//! included.
//!
//! Every case here runs over `MemStore`, or over an offline `CacheStore` for the refusal case: the
//! Postgres halves of `edit_box` are pinned by the store's own `box_identity` suite, and the
//! end-to-end path by `tests/box_probe_pg.rs`.
#![cfg(feature = "testkit")]

use chrono::{DateTime, Utc};
use htui::agent_worker::BoxProbeReport;
use htui::app::{Action, Handled};
use htui::box_settings::{self, BoxesSnapshot, REQUEST_NAMES, spec_view};
use htui::store_worker::{InstallFrame, StoreReply, StoreRequest, ToolLatest, serve};
use htui::testkit::{Harness, SectionBench};
use htui::ui::Theme;
use htui::ui::tabs::settings::{BoxesSection, PromptSection, SettingsSection, SettingsTab};
use htui_agent::box_probe::spec;
use htui_agent::install::InstallRecord;
use htui_agent::install::tool::{Manager, ToolAction, ToolOutcome, ToolPlan, ToolRoute};
use htui_agent::probe::{ProbeOutcome, ProbeStatus};
use htui_agent::{ArchiveFormat, InstallOutcome, InstallPhase, InstallPlan, ManualSteps};
use htui_core::fixtures::{demo_data, ids};
use htui_core::model::readiness::{EntryStatus, LlmSeen, Readiness};
use htui_core::model::{
    AgentId, BoxEdit, BoxId, BoxKind, BoxProbe, BoxRecord, BoxTool, Executor, LogShipLevel,
    ProbedTool, Scope, canonical_declared_tags,
};
use htui_core::store::traits::BOX_PROBE_SPEC_CLEAR_NEEDS_A_TOKEN;
use htui_core::store::{MemStore, StoreError};
use htui_store::{Backend, CacheStore, DATABASE_UNREACHABLE, PgStore};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::{Terminal, TerminalOptions, Viewport};
use serde_json::{Value, json};
use std::path::PathBuf;
use uuid::Uuid;

/// The demo world behind a memory backend: one box, `DESKTOP-HTUI`, which is this box.
fn demo() -> Backend {
    Backend::memory(MemStore::demo())
}

/// The demo world plus a second box of the demo user, `SECOND-BOX`, whose id sorts before the
/// fixture box's.
fn two_boxes() -> MemStore {
    let mut data = demo_data();
    let mut second = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    second.id = BoxId::from_uuid(Uuid::from_u128(1));
    second.hostname = "SECOND-BOX".to_owned();
    data.boxes.push(second);
    MemStore::from_demo(data)
}

/// [`two_boxes`] with `SECOND-BOX` handed to `htui worker` (MOD-41 plan D10): its settings blob
/// keeps the fixture's admission limit beside `executor`.
fn two_boxes_one_worker() -> MemStore {
    let mut data = demo_data();
    let mut second = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    second.id = BoxId::from_uuid(Uuid::from_u128(1));
    second.hostname = "SECOND-BOX".to_owned();
    second.settings = json!({ "max_concurrent_items": 2, "executor": "worker" });
    data.boxes.push(second);
    MemStore::from_demo(data)
}

/// The snapshot a `Boxes` reply carries, or a panic naming what came back instead.
#[track_caller]
fn boxes(reply: StoreReply) -> BoxesSnapshot {
    match reply {
        StoreReply::Boxes(snapshot) => *snapshot,
        other => panic!("expected boxes: {other:?}"),
    }
}

/// The snapshot a `BoxesStale` reply carries, or a panic naming what came back instead.
#[track_caller]
fn stale(reply: StoreReply) -> BoxesSnapshot {
    match reply {
        StoreReply::BoxesStale(snapshot) => *snapshot,
        other => panic!("expected a stale reply: {other:?}"),
    }
}

/// The `Failed` reply's `(request, message)`, or a panic naming what came back instead.
#[track_caller]
fn refusal(reply: StoreReply) -> (&'static str, String) {
    match reply {
        StoreReply::Failed { request, message } => (request, message),
        other => panic!("expected a refusal: {other:?}"),
    }
}

/// An `EditBox` request: only the fields given are `Some`.
fn edit(box_id: BoxId, expected: i32, tags: Option<&[&str]>, quirks: Option<&str>) -> StoreRequest {
    StoreRequest::EditBox {
        box_id,
        expected,
        edit: BoxEdit {
            declared_tags: tags.map(|tags| tags.iter().map(|&tag| tag.to_owned()).collect()),
            quirks: quirks.map(str::to_owned),
            executor: None,
        },
    }
}

/// A `SetProbeSpec` request (MOD-51 D4): `overlay: None` clears, `expected: None` expects no row.
fn set_spec(overlay: Option<Value>, expected: Option<DateTime<Utc>>) -> StoreRequest {
    StoreRequest::SetProbeSpec { overlay, expected }
}

/// The token of the stored overlay row a snapshot carries, or a panic when there is no row.
#[track_caller]
fn spec_token(snapshot: &BoxesSnapshot) -> DateTime<Utc> {
    snapshot
        .spec
        .stored
        .as_ref()
        .map(|row| row.updated_at)
        .unwrap_or_else(|| panic!("a stored overlay row: {:?}", snapshot.spec))
}

/// The record of `id` in a snapshot, or a panic listing what the snapshot holds.
#[track_caller]
fn record(snapshot: &BoxesSnapshot, id: BoxId) -> &BoxRecord {
    snapshot
        .boxes
        .iter()
        .find(|record| record.row.id == id)
        .unwrap_or_else(|| panic!("no box {id} in {:?}", snapshot.boxes))
}

/// A stored overlay adding `terraform`: the `terraform_spec()` document of `tests/box_probe_pg.rs`.
fn terraform_spec() -> Value {
    json!({
        "tools": {
            "terraform": {
                "kind": "path",
                "names": ["terraform"],
                "version": { "args": ["version"], "pattern": "^Terraform v(\\S+)" }
            }
        }
    })
}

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

// -------------------------------------------------------------------------------------------
// ---- section (T4) ----
//
// The same boxes from the other end: a `SectionBench` for the keys and replies a frame cannot show
// (a request that was emitted, the token it carried), and a `Harness` or `render_section` for the
// frames a user sees. The section holds no store (`R-NF-3`), so every snapshot it is handed came
// out of `box_settings::serve`, or is one of those edited by hand to stand for a later read.
//
// Every frame snapshot runs under the digest filter (D57): the seed's digest moves whenever
// `spec.json` does, for a reason that has nothing to do with this section.
// -------------------------------------------------------------------------------------------

/// The `(filter, replacement)` every `box_settings__*` frame snapshot runs under (D57).
const DIGEST_FILTER: (&str, &str) = (r"\b[0-9a-f]{12}\b", "<digest>");

/// The snapshot a `Boxes` read answers over `store`.
async fn snap_of(store: MemStore) -> BoxesSnapshot {
    boxes(serve(&Backend::memory(store), &StoreRequest::Boxes).await)
}

/// Hands the section one read's reply and drops whatever it emitted.
fn feed(bench: &SectionBench, section: &mut BoxesSection, snapshot: &BoxesSnapshot) {
    bench.reply(section, &StoreReply::Boxes(Box::new(snapshot.clone())));
    let _ = bench.drained();
}

/// A bench and a section with `snapshot` already delivered as a read's reply.
async fn bench_with(snapshot: &BoxesSnapshot) -> (SectionBench, BoxesSection) {
    let bench = SectionBench::new().await;
    let mut section = BoxesSection::new();
    feed(&bench, &mut section, snapshot);
    (bench, section)
}

/// A settled Settings tab over `store` with the boxes section alone registered.
async fn boxes_over(store: MemStore) -> Harness {
    let mut harness =
        Harness::over(store).with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
            BoxesSection::new(),
        )])));
    harness.settle().await;
    harness
}

/// Every request the section emitted since the last drain.
fn requests(bench: &SectionBench) -> Vec<StoreRequest> {
    bench
        .drained()
        .into_iter()
        .filter_map(|action| match action {
            Action::Store(request) => Some(request),
            _ => None,
        })
        .collect()
}

/// The request names, for assertions that care only which requests went out.
fn names(requests: &[StoreRequest]) -> Vec<&'static str> {
    requests.iter().map(StoreRequest::name).collect()
}

/// The one `EditBox` in `requests`, or a panic naming what went out instead.
#[track_caller]
fn only_edit(requests: &[StoreRequest]) -> (BoxId, i32, BoxEdit) {
    match requests {
        [
            StoreRequest::EditBox {
                box_id,
                expected,
                edit,
            },
        ] => (*box_id, *expected, edit.clone()),
        other => panic!("expected exactly one edit_box: {other:?}"),
    }
}

/// Types one key per char, as a user would: a space is `space` and a newline is `enter`, because
/// the chord parser trims a bare `" "` to nothing.
fn type_at(bench: &SectionBench, section: &mut BoxesSection, text: &str) {
    for c in text.chars() {
        let chord = match c {
            ' ' => "space".to_owned(),
            '\n' => "enter".to_owned(),
            other => other.to_string(),
        };
        bench.key(section, &chord);
    }
}

/// The tags an edit sets, as `&str`s.
fn tags_of(edit: &BoxEdit) -> Option<Vec<&str>> {
    edit.declared_tags
        .as_ref()
        .map(|tags| tags.iter().map(String::as_str).collect())
}

/// The detail pane's `host` row for `hostname`: the 14-wide label column and the form's two-cell
/// gap (MOD-115 M3), then the value.
fn host_row(hostname: &str) -> String {
    format!("{:<16}{hostname}", "host")
}

/// The detail pane's `executor` row for `executor`: the 14-wide label column and the form's
/// two-cell gap (MOD-115 M3), then the value.
fn executor_row(executor: &str) -> String {
    format!("{:<16}{executor}", "executor")
}

/// A frame's words joined by single spaces, so a sentence the detail pane wrapped reads whole. The
/// kit form's `▌` marks every row of its focused field (MOD-115 M3), so it is read as a blank.
fn words(frame: &str) -> String {
    frame
        .replace('\u{258c}', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The last line of a frame that is not blank: the notice when one shows, else the hint.
fn last_line(frame: &str) -> &str {
    frame
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
}

/// The demo snapshot with the fixture box's token set to `version`.
async fn demo_at_version(version: i32) -> BoxesSnapshot {
    let mut snapshot = snap_of(MemStore::demo()).await;
    snapshot.boxes[0].row.edit_version = version;
    snapshot
}

/// A snapshot whose fixture box moved everywhere a reconnect and a probe write, but whose token
/// did not: the read a reconnect issues after an editor opened.
fn reconnected(snapshot: &BoxesSnapshot) -> BoxesSnapshot {
    let mut later = snapshot.clone();
    let row = &mut later.boxes[0].row;
    let moved = row.updated_at + chrono::Duration::hours(3);
    row.updated_at = moved;
    row.last_seen_at = moved;
    row.last_probed_at = Some(moved);
    row.os_version = "10.0.26300".to_owned();
    later
}

/// D47: the one read, whatever the scope (boxes are the user's, not the workspace's), and since
/// MOD-179 M2-D2b the code tools' latest versions, from the runtime's cache, and since MOD-128
/// M2 T5 how ready the catalogue's tools are, from its cache too.
#[tokio::test]
async fn activation_asks_for_boxes() {
    let workspaces = MemStore::demo()
        .workspaces()
        .await
        .expect("the memory store never fails");
    assert!(workspaces.len() >= 2, "the fixture has two workspaces");
    let section = BoxesSection::new();

    for workspace in &workspaces[..2] {
        let wanted = section.wants_requests(&Scope::from_workspace(workspace));
        assert!(
            matches!(
                wanted.as_slice(),
                [
                    StoreRequest::Boxes,
                    StoreRequest::ToolVersions { refresh: false },
                    StoreRequest::BundleReadiness { refresh: false }
                ]
            ),
            "one `boxes` read, one cached versions read and one cached readiness read in {}: \
             {wanted:?}",
            workspace.name
        );
    }
}

/// D47, D62: `j` and `k` move between the listed boxes and stop at the ends.
#[tokio::test]
async fn j_and_k_move_the_selection() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes()).await).await;
    let this_box = host_row("DESKTOP-HTUI (this box)");
    let second = host_row("SECOND-BOX");

    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&this_box),
        "the first read selects this box: {frame}"
    );

    assert_eq!(bench.key(&mut section, "j"), Handled::Consumed);
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&this_box),
        "`j` stops at the last box: {frame}"
    );

    bench.key(&mut section, "k");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains(&second), "`k` moves up: {frame}");

    bench.key(&mut section, "k");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&second),
        "`k` stops at the first box: {frame}"
    );

    bench.key(&mut section, "down");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains(&this_box), "`Down` moves down: {frame}");
    assert!(requests(&bench).is_empty(), "moving reads nothing");
}

/// D48: `t` opens the tag editor over the stored list, and `Enter` sends the tags alone.
#[tokio::test]
async fn t_opens_the_tag_editor_prefilled_and_enter_sends_only_the_tags() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    assert_eq!(bench.key(&mut section, "t"), Handled::Consumed);
    assert!(section.captures_input());
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&format!("{:<16}gpu", "declared tags")),
        "the field holds the stored list: {frame}"
    );

    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");

    let (box_id, expected, edit) = only_edit(&requests(&bench));
    assert_eq!(box_id, ids::BOX);
    assert_eq!(expected, 0);
    assert_eq!(tags_of(&edit), Some(vec!["gpu", "vulkan"]));
    assert_eq!(edit.quirks, None, "only the edited field is sent");
}

/// D44, D48: `e` opens the quirks editor; `Enter` breaks the line and `ctrl-s` sends the quirks
/// alone.
#[tokio::test]
async fn e_opens_the_quirks_editor_and_ctrl_s_sends_only_the_quirks() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "e");
    assert!(section.captures_input());
    type_at(&bench, &mut section, "a\nb");
    assert!(requests(&bench).is_empty(), "`Enter` breaks the line");
    bench.key(&mut section, "ctrl-s");

    let (box_id, expected, edit) = only_edit(&requests(&bench));
    assert_eq!(box_id, ids::BOX);
    assert_eq!(expected, 0);
    assert_eq!(edit.quirks.as_deref(), Some("a\nb"));
    assert_eq!(edit.declared_tags, None, "only the edited field is sent");
}

/// D48, D59: unchanged text closes the editor without a write; "unchanged" is the parsed list, so
/// `gpu, gpu` is the list the editor opened on.
#[tokio::test]
async fn unchanged_text_closes_the_editor_without_a_request() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "t");
    bench.key(&mut section, "enter");
    assert!(requests(&bench).is_empty(), "nothing was typed");
    assert!(!section.captures_input(), "back to browse");

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", gpu");
    bench.key(&mut section, "enter");
    assert!(
        requests(&bench).is_empty(),
        "the same list: {:?}",
        names(&requests(&bench))
    );
    assert!(!section.captures_input());

    bench.key(&mut section, "e");
    bench.key(&mut section, "ctrl-s");
    assert!(requests(&bench).is_empty(), "the same quirks");
    assert!(!section.captures_input());
}

/// D42, D48: a tag the rule refuses keeps the editor open over the text and sends nothing.
#[tokio::test]
async fn an_invalid_tag_keeps_the_editor_open_and_sends_nothing() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", Bad Tag");
    bench.key(&mut section, "enter");

    assert!(requests(&bench).is_empty());
    assert!(section.captures_input(), "the editor stays open");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("`Bad Tag`"),
        "the rule's sentence names the tag: {frame}"
    );
}

/// PRD metric "a reconnect does not stale an open editor" (D39, D48), the section half: a plain
/// read that lands under an open editor replaces the list and leaves the text and the token alone.
#[tokio::test]
async fn a_reload_between_open_and_save_keeps_the_editor_token() {
    let opened = demo_at_version(3).await;
    let (bench, mut section) = bench_with(&opened).await;

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    feed(&bench, &mut section, &reconnected(&opened));

    assert!(section.captures_input(), "a read closes no editor");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("gpu, vulkan"),
        "the typed text is kept: {frame}"
    );
    assert!(
        frame.contains("10.0.26300"),
        "the list is the new one: {frame}"
    );

    bench.key(&mut section, "enter");
    let (box_id, expected, edit) = only_edit(&requests(&bench));
    assert_eq!(box_id, ids::BOX);
    assert_eq!(expected, 3, "the token the editor opened on");
    assert_eq!(tags_of(&edit), Some(vec!["gpu", "vulkan"]));
}

/// D48: a spent token keeps the typed text, takes the current row's token and says so; `Enter`
/// retries against it.
#[tokio::test]
async fn boxes_stale_keeps_the_text_takes_the_new_token_and_says_changed_elsewhere() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    only_edit(&requests(&bench));

    let now = demo_at_version(5).await;
    bench.reply(&mut section, &StoreReply::BoxesStale(Box::new(now)));
    assert!(section.captures_input(), "the editor stays open");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("gpu, vulkan"),
        "the typed text is kept: {frame}"
    );
    assert!(
        frame.contains("changed elsewhere since you opened it"),
        "the notice says so: {frame}"
    );

    bench.key(&mut section, "enter");
    let (box_id, expected, edit) = only_edit(&requests(&bench));
    assert_eq!(box_id, ids::BOX);
    assert_eq!(expected, 5, "the current row's token");
    assert_eq!(tags_of(&edit), Some(vec!["gpu", "vulkan"]));
}

/// D48: a stale snapshot without the edited box closes the editor as deleted elsewhere; with no
/// editor open, a stale snapshot says nothing was written.
#[tokio::test]
async fn a_stale_snapshot_without_the_box_closes_the_editor() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes()).await).await;
    let mut without = snap_of(two_boxes()).await;
    without.boxes.retain(|record| record.row.id != ids::BOX);

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    let _ = requests(&bench);
    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(without.clone())),
    );

    assert!(!section.captures_input(), "the editor closed");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("deleted elsewhere"), "{frame}");

    bench.reply(&mut section, &StoreReply::BoxesStale(Box::new(without)));
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("changed elsewhere; nothing was written"),
        "no editor to retry from: {frame}"
    );
}

/// D56: the `Boxes` that answers the section's own save closes the editor and clears the notice.
#[tokio::test]
async fn the_reply_to_a_save_closes_the_editor() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    let browse = last_line(&bench.render_section(&section, 100)).to_owned();

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    only_edit(&requests(&bench));
    feed(&bench, &mut section, &demo_at_version(1).await);

    assert!(
        !section.captures_input(),
        "the reply to a save closes the editor"
    );
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        last_line(&frame),
        browse,
        "no notice under the hint: {frame}"
    );
}

/// D56: a second save while the first is in flight sends nothing and says so.
#[tokio::test]
async fn a_second_save_while_saving_sends_nothing() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    bench.key(&mut section, "enter");

    only_edit(&requests(&bench));
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still saving the box \u{2014} wait for the store's answer"),
        "{frame}"
    );
}

/// §6.4: a refused save keeps the editor over its text, says why, and frees the next save; an
/// offline refusal is never followed by a `Boxes` that would clear `busy` instead.
#[tokio::test]
async fn a_refused_save_keeps_the_editor_and_frees_the_next_save() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    only_edit(&requests(&bench));
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "edit_box",
            message: "store unreachable".to_owned(),
        },
    );

    assert!(section.captures_input(), "the editor stays open");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("store unreachable"), "{frame}");
    assert!(!frame.contains("saving\u{2026}"), "{frame}");
    assert!(frame.contains("gpu, vulkan"), "{frame}");

    bench.key(&mut section, "enter");
    let (_, expected, _) = only_edit(&requests(&bench));
    assert_eq!(expected, 0);
    let frame = bench.render_section(&section, 100);
    assert!(
        !frame.contains("still saving the box \u{2014} wait for the store's answer"),
        "{frame}"
    );
}

/// D56 (the kinds section's `blocked`): no editor opens while a save is in flight, because that
/// save's reply closes whatever editor is open and would take the new one's text with it.
#[tokio::test]
async fn no_editor_opens_while_a_save_is_in_flight() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    only_edit(&requests(&bench));
    bench.key(&mut section, "esc");
    bench.key(&mut section, "e");

    assert!(!section.captures_input(), "no editor opened");
    assert!(requests(&bench).is_empty());
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still saving the box \u{2014} wait for the store's answer"),
        "{frame}"
    );
}

/// OQ-16: over the quirks editor `Enter` breaks the line, so the stale notice names `ctrl-s` as
/// the retry, and it is still drawn as an error.
#[tokio::test]
async fn a_stale_reply_over_the_quirks_editor_names_ctrl_s() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "no admin rights");
    bench.key(&mut section, "ctrl-s");
    only_edit(&requests(&bench));
    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(demo_at_version(5).await)),
    );

    assert!(section.captures_input(), "the editor stays open");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("changed elsewhere since you opened it"),
        "{frame}"
    );
    assert!(frame.contains("Ctrl+s retries"), "{frame}");
    assert!(!frame.contains("Enter retries"), "{frame}");

    bench.key(&mut section, "ctrl-s");
    let (_, expected, edit) = only_edit(&requests(&bench));
    assert_eq!(expected, 5, "the current row's token");
    assert_eq!(edit.quirks.as_deref(), Some("no admin rights"));
}

/// A refused read over an open editor leaves the editor on screen under the refusal, since it
/// still takes the keys; in Browse, `t`/`e`/`p`/`w`/`s` do nothing over a list the read did
/// not confirm (MOD-51 F-3 for `s`).
#[tokio::test]
async fn a_refused_read_keeps_an_open_editor_visible_and_blocks_new_ones() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    let refused = StoreReply::Failed {
        request: "boxes",
        message: "store unreachable".to_owned(),
    };

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.reply(&mut section, &refused);
    assert!(section.captures_input(), "the editor stays open");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("boxes unavailable: store unreachable"),
        "{frame}"
    );
    assert!(
        frame.contains("gpu, vulkan"),
        "the editor is on screen: {frame}"
    );

    bench.key(&mut section, "esc");
    for key in ["t", "e", "p", "w", "s"] {
        bench.key(&mut section, key);
        assert!(!section.captures_input(), "{key} opened nothing");
    }
    assert!(requests(&bench).is_empty());
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("boxes unavailable: store unreachable"),
        "{frame}"
    );
    assert!(!frame.contains("gpu, vulkan"), "{frame}");
}

/// D49: `p` on this box sends milestone 1's `ProbeBox`, and the hint says a probe is running.
#[tokio::test]
async fn p_on_this_box_sends_probe_box() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes()).await).await;

    assert_eq!(bench.key(&mut section, "p"), Handled::Consumed);

    assert_eq!(names(&requests(&bench)), ["probe_box"]);
    let hint = bench.key_hint(&section);
    assert!(hint.contains("probing\u{2026}"), "{hint}");
}

/// One `ProbeBox` in flight: a second `p` sends nothing, because a second request would
/// supersede the first's seq and drop its `BoxProbed` (and so the re-read) at the shell.
#[tokio::test]
async fn p_while_probing_sends_nothing() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes()).await).await;
    bench.key(&mut section, "p");
    assert_eq!(names(&requests(&bench)), ["probe_box"]);

    assert_eq!(bench.key(&mut section, "p"), Handled::Consumed);

    assert!(requests(&bench).is_empty());
    let frame = bench.render_section(&section, 100);
    let hint = bench.key_hint(&section);
    assert!(hint.contains("probing\u{2026}"), "{hint}");
    assert!(
        frame.contains("a box probe is running on this box"),
        "{frame}"
    );

    bench.reply(
        &mut section,
        &StoreReply::BoxProbed(BoxProbeReport::default()),
    );
    assert_eq!(names(&requests(&bench)), ["boxes"]);
}

/// PRD D4: the probe runs on this box only; on another box `p` sends nothing and says why.
#[tokio::test]
async fn p_on_another_box_sends_nothing_and_says_why() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes()).await).await;

    bench.key(&mut section, "k");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains(&host_row("SECOND-BOX")), "{frame}");
    assert_eq!(bench.key(&mut section, "p"), Handled::Consumed);

    assert!(requests(&bench).is_empty());
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("the probe runs on this box only"), "{frame}");
}

/// D49: a probe's report carries counts, not rows, so the section reads the boxes again.
#[tokio::test]
async fn a_box_probed_reply_asks_for_boxes_again() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "p");
    let _ = requests(&bench);

    bench.reply(
        &mut section,
        &StoreReply::BoxProbed(BoxProbeReport::default()),
    );

    assert_eq!(names(&requests(&bench)), ["boxes"]);
    let frame = bench.render_section(&section, 100);
    assert!(
        !frame.contains("probing\u{2026}"),
        "the probe is over: {frame}"
    );
}

/// D49: a refused probe lands on the section's notice line.
#[tokio::test]
async fn a_failed_probe_box_lands_on_the_notice_line() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "p");
    let _ = requests(&bench);

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "probe_box",
            message: "a box probe is already running".to_owned(),
        },
    );

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("a box probe is already running"), "{frame}");
    assert!(!frame.contains("probing\u{2026}"), "{frame}");
}

/// D47: the section takes typed text exactly while an editor is open, and a save in flight keeps
/// it open until the reply.
#[tokio::test]
async fn the_section_captures_input_only_while_an_editor_is_open() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    assert!(!section.captures_input(), "browse");
    bench.key(&mut section, "t");
    assert!(section.captures_input(), "the tag editor");
    bench.key(&mut section, "esc");
    assert!(!section.captures_input(), "`Esc` cancels");
    bench.key(&mut section, "e");
    assert!(section.captures_input(), "the quirks editor");
    type_at(&bench, &mut section, "x");
    bench.key(&mut section, "ctrl-s");
    only_edit(&requests(&bench));
    assert!(section.captures_input(), "open until the reply");
}

/// OQ-16: a `CONTROL` chord passes through an open quirks editor, so the global `ctrl-c` binding
/// (MOD-52) quits from it. The quit itself is pinned in `tests/hierarchy.rs`.
#[tokio::test]
async fn ctrl_c_passes_through_an_open_quirks_editor() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "e");
    assert_eq!(bench.key(&mut section, "ctrl-c"), Handled::Pass);
    assert!(section.captures_input(), "the editor is still open");
}

/// MOD-67 M3 (D10, D14): `[settings.boxes] reload = "f5"` is a narrower override of the shared
/// `common.reload`. Boxes reloads on `F5`, not on `r`, and its hint says so; the Prompt section
/// beside it still reloads on `r`, because the override row lives in boxes' stack alone.
#[tokio::test]
async fn a_boxes_reload_override_moves_boxes_alone() {
    let keys = htui::keys::load_str("version = 1\n[settings.boxes]\nreload = \"f5\"\n")
        .expect("the key file loads");
    let mut harness = Harness::over(MemStore::demo())
        .with_keys(keys)
        .with_tab(Box::new(SettingsTab::with_sections(vec![
            Box::new(BoxesSection::new()),
            Box::new(PromptSection::new()),
        ])));
    harness.settle().await;

    let frame = harness.render();
    assert!(frame.contains(" Boxes "), "{frame}");
    assert!(
        frame.contains("\u{b7} F5 reload"),
        "the hint names F5: {frame}"
    );
    assert!(!frame.contains("r reload"), "{frame}");

    harness.key("r");
    assert_eq!(harness.queued(), 0, "`r` is not boxes' reload any more");
    harness.key("f5");
    // MOD-179 M2-D2b: and the code tools' latest versions, from the cache; MOD-128 M2 T5: and
    // how ready they are.
    assert_eq!(
        harness.queued(),
        3,
        "`F5` reads the boxes, the versions and the readiness"
    );
    harness.settle().await;

    harness.key("l");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains("e edit \u{b7} r reload"),
        "Prompt's hint is unchanged: {frame}"
    );
    harness.key("f5");
    assert_eq!(harness.queued(), 0, "`F5` is boxes' alone");
    harness.key("r");
    assert_eq!(harness.queued(), 1, "Prompt still reloads on `r`");
}

/// MOD-67 M3 (D13), M4 (D6): a rebound `form.save` saves the quirks editor under its new chord
/// and the hint names it; the `TextArea` passes `ctrl-s` like every chord, so `ctrl-s` saves only
/// while it is `form.save`'s chord (the defaults).
#[tokio::test]
async fn a_rebound_save_saves_the_quirks_editor_and_ctrl_s_no_longer_does() {
    let keys = htui::keys::load_str("version = 1\n[form]\nsave = \"ctrl-x\"\n")
        .expect("the key file loads");
    let bench = SectionBench::new().await.with_keys(keys);
    let mut section = BoxesSection::new();
    feed(&bench, &mut section, &snap_of(MemStore::demo()).await);

    bench.key(&mut section, "e");
    let hint = bench.key_hint(&section);
    assert!(
        hint.contains("Ctrl+x saves \u{b7} Esc cancels \u{b7} Enter breaks the line"),
        "{hint}"
    );
    type_at(&bench, &mut section, "x");
    let typed = bench.render_section(&section, 100);
    bench.key(&mut section, "ctrl-s");
    assert!(requests(&bench).is_empty(), "`ctrl-s` sends nothing");
    assert_eq!(
        bench.render_section(&section, 100),
        typed,
        "`ctrl-s` typed nothing and the draft is kept"
    );
    assert_eq!(bench.key(&mut section, "ctrl-x"), Handled::Consumed);
    only_edit(&requests(&bench));

    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "x");
    bench.key(&mut section, "ctrl-s");
    only_edit(&requests(&bench));
}

/// MOD-67 M3 (ANA-26 §2.6 defect 1): a browse key is a chord, modifiers included, so `ctrl-s`
/// opens no spec editor and `ctrl-t`, `ctrl-e`, `ctrl-p`, `ctrl-r` do nothing; at the executor
/// question `alt-y` writes nothing. A modal mode passes CONTROL, ALT and function keys to the
/// shell (`F1` is help) and swallows every other unused key.
#[tokio::test]
async fn modifier_chords_are_not_their_letters_in_boxes() {
    let (bench, mut section) = bench_with(&demo_at_version(3).await).await;

    for chord in ["ctrl-s", "ctrl-t", "ctrl-e", "alt-w", "ctrl-p", "ctrl-r"] {
        assert_eq!(bench.key(&mut section, chord), Handled::Pass, "`{chord}`");
        assert!(!section.captures_input(), "`{chord}` opens nothing");
    }
    assert!(bench.drained().is_empty(), "nothing probed or read");

    assert_eq!(bench.key(&mut section, "w"), Handled::Consumed);
    assert_eq!(bench.key(&mut section, "alt-y"), Handled::Pass);
    assert!(section.captures_input(), "`alt-y` answers nothing");
    assert!(requests(&bench).is_empty(), "and writes nothing");
    assert_eq!(bench.key(&mut section, "f1"), Handled::Pass, "help is F1");
    assert_eq!(
        bench.key(&mut section, "q"),
        Handled::Consumed,
        "`q` is swallowed"
    );
    assert_eq!(bench.key(&mut section, "n"), Handled::Consumed);
    assert!(!section.captures_input(), "`n` closed the question");

    bench.key(&mut section, "e");
    assert_eq!(bench.key(&mut section, "f1"), Handled::Pass, "help is F1");
    assert!(section.captures_input(), "the quirks editor is still open");
    bench.key(&mut section, "esc");

    bench.key(&mut section, "t");
    assert_eq!(
        bench.key(&mut section, "tab"),
        Handled::Consumed,
        "the tab stays"
    );
    assert_eq!(bench.key(&mut section, "f1"), Handled::Pass, "help is F1");
    assert!(section.captures_input(), "the tags editor is still open");
}

/// MOD-41 plan D10: the detail pane shows the selected box's executor: `tui` when the key is
/// missing, `worker` as written, and an unknown value as its text.
#[tokio::test]
async fn the_boxes_section_shows_each_box_s_executor() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes_one_worker()).await).await;

    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&host_row("DESKTOP-HTUI (this box)")),
        "{frame}"
    );
    assert!(
        frame.contains(&executor_row("tui")),
        "a box without the key is a TUI box: {frame}"
    );

    bench.key(&mut section, "k");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains(&host_row("SECOND-BOX")), "{frame}");
    assert!(
        frame.contains(&executor_row("worker")),
        "the planted worker box: {frame}"
    );

    let mut snapshot = snap_of(MemStore::demo()).await;
    snapshot.boxes[0].row.settings = json!({ "executor": "container" });
    let (bench, section) = bench_with(&snapshot).await;
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&executor_row("container")),
        "an unknown executor shows its text: {frame}"
    );
}

/// MOD-41 plan D10: `w` asks first and writes nothing; `y` sends the executor alone against the
/// row's token, and the reply to it closes the confirmation; `n` and `Esc` send nothing.
#[tokio::test]
async fn w_flips_the_executor_after_confirmation() {
    let (bench, mut section) = bench_with(&demo_at_version(3).await).await;

    assert_eq!(bench.key(&mut section, "w"), Handled::Consumed);
    assert!(section.captures_input(), "the confirmation takes the keys");
    assert!(requests(&bench).is_empty(), "`w` alone writes nothing");
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains("executor of `DESKTOP-HTUI`: `tui` \u{2192} `worker`?"),
        "{frame}"
    );
    let hint = bench.key_hint(&section);
    assert!(hint.contains("y write \u{b7} n/Esc cancel"), "{hint}");

    assert_eq!(bench.key(&mut section, "y"), Handled::Consumed);
    let (box_id, expected, edit) = only_edit(&requests(&bench));
    assert_eq!(box_id, ids::BOX);
    assert_eq!(expected, 3, "the row's edit_version");
    assert_eq!(
        edit,
        BoxEdit {
            executor: Some(Executor::Worker),
            ..BoxEdit::default()
        },
        "the executor alone"
    );
    feed(&bench, &mut section, &demo_at_version(4).await);
    assert!(
        !section.captures_input(),
        "the reply to the write closes the confirmation"
    );

    for cancel in ["n", "esc"] {
        let (bench, mut section) = bench_with(&demo_at_version(3).await).await;
        bench.key(&mut section, "w");
        assert_eq!(bench.key(&mut section, cancel), Handled::Consumed);
        assert!(!section.captures_input(), "`{cancel}` returns to browse");
        assert!(requests(&bench).is_empty(), "`{cancel}` sends nothing");
    }
}

/// MOD-41 blueprint F-35: `edit_box` refuses an unknown executor, so from `worker` or from any
/// value this build does not know, `w` proposes `tui`, the default.
#[tokio::test]
async fn w_from_worker_or_an_unknown_executor_proposes_tui() {
    for settings in [
        json!({ "executor": "worker" }),
        json!({ "executor": "container" }),
        json!({ "executor": 7 }),
    ] {
        let mut snapshot = snap_of(MemStore::demo()).await;
        snapshot.boxes[0].row.settings = settings.clone();
        let (bench, mut section) = bench_with(&snapshot).await;

        bench.key(&mut section, "w");
        let frame = bench.render_section(&section, 100);
        assert!(
            words(&frame).contains("\u{2192} `tui`? The TUI walks this box's runs again."),
            "{settings}: {frame}"
        );
        bench.key(&mut section, "y");
        let (_, _, edit) = only_edit(&requests(&bench));
        assert_eq!(
            edit.executor,
            Some(Executor::Tui),
            "{settings} flips to tui"
        );
    }
}

/// MOD-41 plan D10, D48: a spent token keeps the confirmation open with the current row's token
/// and the stale notice, which names `y` as the retry; `y` retries against the new token.
#[tokio::test]
async fn a_stale_executor_edit_says_so() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "w");
    bench.key(&mut section, "y");
    only_edit(&requests(&bench));
    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(demo_at_version(5).await)),
    );

    assert!(section.captures_input(), "the confirmation stays open");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("changed elsewhere since you opened it"),
        "{frame}"
    );
    assert!(frame.contains("y retries"), "{frame}");
    assert!(!frame.contains("Enter retries"), "{frame}");

    bench.key(&mut section, "y");
    let (box_id, expected, edit) = only_edit(&requests(&bench));
    assert_eq!(box_id, ids::BOX);
    assert_eq!(expected, 5, "the current row's token");
    assert_eq!(edit.executor, Some(Executor::Worker));
}

/// MOD-41 plan D10, D48: a plain read that drops the flip's own box moves the selection, but the
/// confirmation still names the box `y` writes to, never the newly selected one.
#[tokio::test]
async fn the_executor_confirmation_names_its_own_box_after_it_leaves_the_list() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes_one_worker()).await).await;

    bench.key(&mut section, "k");
    bench.key(&mut section, "w");
    feed(&bench, &mut section, &snap_of(MemStore::demo()).await);

    let frame = words(&bench.render_section(&section, 100));
    assert!(
        frame.contains("executor of `SECOND-BOX`: `worker` \u{2192} `tui`?"),
        "{frame}"
    );
    assert!(!frame.contains("executor of `DESKTOP-HTUI`"), "{frame}");

    bench.key(&mut section, "y");
    let (box_id, _, edit) = only_edit(&requests(&bench));
    assert_eq!(
        box_id,
        BoxId::from_uuid(Uuid::from_u128(1)),
        "the flip's own box"
    );
    assert_eq!(edit.executor, Some(Executor::Tui));
}

/// MOD-41 plan D10: `w` over a save in flight opens nothing and says so, like `t` and `e`.
#[tokio::test]
async fn w_while_a_save_is_in_flight_opens_nothing() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    only_edit(&requests(&bench));
    bench.key(&mut section, "esc");
    assert_eq!(bench.key(&mut section, "w"), Handled::Consumed);

    assert!(!section.captures_input(), "no confirmation opened");
    assert!(requests(&bench).is_empty());
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still saving the box \u{2014} wait for the store's answer"),
        "{frame}"
    );
}

/// MOD-41 plan D10: `w` shadows the global `w` (the Workspaces tab since MOD-116 M1) only over a
/// listed box. Before the first read, over a refused read and over an empty list it passes, so
/// `w` still reaches the Workspaces tab.
#[tokio::test]
async fn w_passes_to_the_workspaces_tab_with_no_box_to_act_on() {
    let bench = SectionBench::new().await;
    let mut section = BoxesSection::new();
    assert_eq!(bench.key(&mut section, "w"), Handled::Pass, "not read yet");

    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "boxes",
            message: "store unreachable".to_owned(),
        },
    );
    assert_eq!(
        bench.key(&mut section, "w"),
        Handled::Pass,
        "a refused read"
    );
    assert!(!section.captures_input());

    let mut empty = snap_of(MemStore::demo()).await;
    empty.boxes.clear();
    let (bench, mut section) = bench_with(&empty).await;
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("no box is registered for this user yet"),
        "{frame}"
    );
    assert_eq!(bench.key(&mut section, "w"), Handled::Pass, "an empty list");
    assert!(!section.captures_input());
    assert!(requests(&bench).is_empty());
}

/// MOD-41 plan D10: a `CONTROL` chord passes through the confirmation, so `ctrl-c` still quits.
#[tokio::test]
async fn ctrl_c_passes_through_the_executor_confirmation() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "w");
    assert_eq!(bench.key(&mut section, "ctrl-c"), Handled::Pass);
    assert!(section.captures_input(), "the confirmation is still open");
}

// ---- the worker log level (MOD-122 M2 D11) ----

/// The detail pane's worker level row for `level`: the 14-wide label column and the form's
/// two-cell gap, then the value. The row is `worker level`, the name the Logs tab and the README
/// use for it (R1 L2).
fn log_level_row(level: &str) -> String {
    format!("{:<16}{level}", "worker level")
}

/// The demo snapshot with the fixture box's settings blob replaced by `settings`.
async fn demo_with_settings(settings: Value) -> BoxesSnapshot {
    let mut snapshot = snap_of(MemStore::demo()).await;
    snapshot.boxes[0].row.settings = settings;
    snapshot
}

/// The one `SetBoxLogLevel` in `requests`, or a panic naming what went out instead.
#[track_caller]
fn only_level(requests: &[StoreRequest]) -> (BoxId, LogShipLevel) {
    match requests {
        [StoreRequest::SetBoxLogLevel { box_id, level }] => (*box_id, *level),
        other => panic!("expected exactly one set_box_log_level: {other:?}"),
    }
}

/// MOD-122 M2 D7, D11: the row shows the box's level, `warn` when the key is missing or unknown;
/// a box that is not a headless worker says where the level applies, a worker box does not.
#[tokio::test]
async fn the_boxes_section_shows_each_box_s_worker_log_level() {
    for settings in [
        json!({}),
        json!({ "log_level": "loud" }),
        json!({ "log_level": 7 }),
    ] {
        let (bench, section) = bench_with(&demo_with_settings(settings.clone()).await).await;
        let frame = bench.render_section(&section, 100);
        assert!(
            frame.contains(&log_level_row("warn")),
            "{settings}: {frame}"
        );
        assert!(
            words(&frame).contains("applies to `htui worker` on this box"),
            "a TUI box says where the level applies: {frame}"
        );
    }

    let snapshot = demo_with_settings(json!({ "executor": "worker", "log_level": "debug" })).await;
    let (bench, section) = bench_with(&snapshot).await;
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains(&log_level_row("debug")), "{frame}");
    assert!(
        !words(&frame).contains("applies to `htui worker` on this box"),
        "a worker box needs no such note: {frame}"
    );
    assert!(
        words(&frame).contains("v cycles"),
        "the help names the key: {frame}"
    );
}

/// MOD-122 M2 D11, F8: `v` cycles `off → error → warn → info → debug → off` over the listed box
/// and sends the next level at once; no editor opens.
#[tokio::test]
async fn v_cycles_the_worker_log_level_and_saves_at_once() {
    for (from, to) in [
        (json!({}), LogShipLevel::Info),
        (json!({ "log_level": "off" }), LogShipLevel::Error),
        (json!({ "log_level": "error" }), LogShipLevel::Warn),
        (json!({ "log_level": "warn" }), LogShipLevel::Info),
        (json!({ "log_level": "info" }), LogShipLevel::Debug),
        (json!({ "log_level": "debug" }), LogShipLevel::Off),
    ] {
        let (bench, mut section) = bench_with(&demo_with_settings(from.clone()).await).await;

        assert_eq!(bench.key(&mut section, "v"), Handled::Consumed, "{from}");
        assert!(!section.captures_input(), "`v` opens no editor");
        assert_eq!(only_level(&requests(&bench)), (ids::BOX, to), "{from}");
    }

    // The reply to the write is the read that shows it.
    let (bench, mut section) = bench_with(&demo_with_settings(json!({})).await).await;
    bench.key(&mut section, "v");
    only_level(&requests(&bench));
    feed(
        &bench,
        &mut section,
        &demo_with_settings(json!({ "log_level": "info" })).await,
    );
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains(&log_level_row("info")), "{frame}");
    bench.key(&mut section, "v");
    assert_eq!(
        only_level(&requests(&bench)),
        (ids::BOX, LogShipLevel::Debug),
        "the reply freed the next write"
    );
}

/// MOD-122 M2 D11: the browse hint offers the key.
#[tokio::test]
async fn the_browse_hint_offers_the_log_level() {
    let (bench, section) = bench_with(&snap_of(MemStore::demo()).await).await;
    let hint = bench.key_hint(&section);
    assert!(hint.contains("v worker level"), "{hint}");
}

/// MOD-122 M2 D11: a refused write shows the store's sentence, keeps the level on screen and frees
/// the next write.
#[tokio::test]
async fn a_refused_log_level_write_keeps_the_old_level_and_says_why() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "v");
    only_level(&requests(&bench));
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "set_box_log_level",
            message: "store unreachable".to_owned(),
        },
    );

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains(&log_level_row("warn")), "{frame}");
    assert!(last_line(&frame).contains("store unreachable"), "{frame}");
    bench.key(&mut section, "v");
    assert_eq!(
        only_level(&requests(&bench)),
        (ids::BOX, LogShipLevel::Info),
        "a second `v` retries"
    );
}

/// MOD-122 M2 F9: a box gone under the write answers `BoxesStale`, and the section says it was
/// deleted elsewhere over the list without it.
#[tokio::test]
async fn a_log_level_write_on_a_vanished_box_says_deleted_elsewhere() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes()).await).await;

    bench.key(&mut section, "k");
    bench.key(&mut section, "v");
    let (box_id, _) = only_level(&requests(&bench));
    assert_eq!(box_id, BoxId::from_uuid(Uuid::from_u128(1)), "SECOND-BOX");
    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(snap_of(MemStore::demo()).await)),
    );

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("deleted elsewhere"), "{frame}");
    assert!(!frame.contains("SECOND-BOX"), "{frame}");
    assert!(!section.captures_input());
}

/// MOD-122 M2 R1 L6: `v` cycles from Browse only, so the row's help names the key only there; an
/// open editor or the executor confirm keeps the rest of the help.
#[tokio::test]
async fn the_level_help_names_its_key_only_in_browse() {
    for key in ["t", "e", "w"] {
        let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
        assert_eq!(bench.key(&mut section, key), Handled::Consumed, "{key}");
        let frame = bench.render_section(&section, 100);
        let words = words(&frame);
        assert!(
            words.contains("applies to `htui worker` on this box"),
            "{key}: {frame}"
        );
        assert!(!words.contains("v cycles"), "{key}: {frame}");
    }
}

/// MOD-122 M2 D11: `v` over a write in flight sends nothing and says so in words.
#[tokio::test]
async fn v_while_a_save_is_in_flight_sends_nothing() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "v");
    only_level(&requests(&bench));
    assert_eq!(bench.key(&mut section, "v"), Handled::Consumed);

    assert!(requests(&bench).is_empty(), "the second `v` sends nothing");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still saving the worker level \u{2014} wait for the store's answer"),
        "{frame}"
    );
}

/// MOD-122 M2 D11: with no box to act on (before the first read, over a refused read, over an
/// empty list) `v` passes and sends nothing.
#[tokio::test]
async fn v_passes_with_no_box_to_act_on() {
    let bench = SectionBench::new().await;
    let mut section = BoxesSection::new();
    assert_eq!(bench.key(&mut section, "v"), Handled::Pass, "not read yet");

    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "boxes",
            message: "store unreachable".to_owned(),
        },
    );
    assert_eq!(
        bench.key(&mut section, "v"),
        Handled::Pass,
        "a refused read"
    );

    let mut empty = snap_of(MemStore::demo()).await;
    empty.boxes.clear();
    let (bench, mut section) = bench_with(&empty).await;
    assert_eq!(bench.key(&mut section, "v"), Handled::Pass, "an empty list");
    assert!(requests(&bench).is_empty());
}

// ---- the probe spec editor (MOD-51 D6) ----

/// The demo world with the terraform overlay stored, so the spec editor opens over a row.
fn terraform_store() -> MemStore {
    let store = MemStore::demo();
    store.set_app_setting(spec::SETTING_KEY, terraform_spec());
    store
}

/// The demo read with its box list emptied: the spec is app-wide, so `s` still works over it.
async fn no_boxes() -> BoxesSnapshot {
    let mut snapshot = snap_of(MemStore::demo()).await;
    snapshot.boxes.clear();
    snapshot
}

/// `snapshot` with its stored overlay row's token moved to `at`: the read after another writer.
fn spec_at(snapshot: &BoxesSnapshot, at: DateTime<Utc>) -> BoxesSnapshot {
    let mut later = snapshot.clone();
    later
        .spec
        .stored
        .as_mut()
        .expect("a stored overlay row")
        .updated_at = at;
    later
}

/// `snapshot` with no stored overlay row: the read after another writer cleared it.
fn spec_gone(snapshot: &BoxesSnapshot) -> BoxesSnapshot {
    let mut later = snapshot.clone();
    later.spec.stored = None;
    later
}

/// The one `SetProbeSpec` in `requests` as `(overlay, expected)`, or a panic naming what went out.
#[track_caller]
fn only_spec(requests: &[StoreRequest]) -> (Option<Value>, Option<DateTime<Utc>>) {
    match requests {
        [StoreRequest::SetProbeSpec { overlay, expected }] => (overlay.clone(), *expected),
        other => panic!("expected exactly one set_probe_spec: {other:?}"),
    }
}

/// Empties an editor holding `text` with the cursor at its end, one `backspace` per char.
fn clear_editor(bench: &SectionBench, section: &mut BoxesSection, text: &str) {
    for _ in text.chars() {
        bench.key(section, "backspace");
    }
}

/// The terraform overlay as the editor shows it.
fn terraform_text() -> String {
    serde_json::to_string_pretty(&terraform_spec()).expect("a JSON value prints")
}

/// MOD-51 D6, F-6(c): `s` opens the spec editor over the stored overlay pretty-printed, under the
/// effective spec's line and the title; nothing is sent.
#[tokio::test]
async fn s_opens_the_spec_editor_over_the_pretty_printed_overlay() {
    let (bench, mut section) = bench_with(&snap_of(terraform_store()).await).await;

    assert_eq!(bench.key(&mut section, "s"), Handled::Consumed);
    assert!(section.captures_input(), "the spec editor takes the keys");
    let frame = bench.render_section(&section, 100);
    for expected in [
        "\"terraform\": {",
        "\"kind\": \"path\"",
        "stored overlay, merged into the seed by tool name; blank clears it",
        "probe spec: seed + stored overlay \u{b7} ",
    ] {
        assert!(frame.contains(expected), "`{expected}` in {frame}");
    }
    assert_eq!(
        bench.key_hint(&section),
        "Ctrl+s saves \u{b7} Esc cancels \u{b7} Enter breaks the line \u{b7} blank clears",
        "{frame}"
    );
    assert!(requests(&bench).is_empty(), "opening sends nothing");
}

/// MOD-115 M3 (Definition of ported, item 3): the spec editor's title names no setting key, and
/// it wraps in a narrow body rather than clipping.
#[tokio::test]
async fn the_spec_editor_title_names_no_setting_key_and_wraps() {
    let (bench, mut section) = bench_with(&snap_of(terraform_store()).await).await;
    bench.key(&mut section, "s");
    assert!(section.captures_input(), "the spec editor takes the keys");
    let frame = bench.render_section(&section, 40);
    assert!(
        !frame.contains("box_probe_spec"),
        "no setting key on screen: {frame}"
    );
    for expected in ["stored overlay, merged into the seed by", "blank clears it"] {
        assert!(frame.contains(expected), "`{expected}` in {frame}");
    }
}

/// MOD-51 D6, F-3: the spec is app-wide, so over a read list with no box in it the hint offers
/// `s` and the editor opens; its save expects no row.
#[tokio::test]
async fn s_with_no_box_listed_still_opens_the_spec_editor() {
    let (bench, mut section) = bench_with(&no_boxes().await).await;
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("no box is registered for this user yet"),
        "{frame}"
    );
    assert_eq!(bench.key_hint(&section), "s spec \u{b7} r reload");

    bench.key(&mut section, "s");
    assert!(
        section.captures_input(),
        "the spec editor opens over no box"
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("probe spec: seed \u{b7} "),
        "the spec in force is on screen with no box listed (F-6(c)): {frame}"
    );
    // The spec line is drawn over an empty list in Browse too (review LOW-6), so the editor's own
    // title is what proves the editor is the thing drawn.
    assert!(
        frame.contains("stored overlay, merged into the seed by tool name"),
        "the spec editor is drawn over no box: {frame}"
    );

    bench.paste(&mut section, r#"{"tools": {}}"#);
    bench.key(&mut section, "ctrl-s");
    assert_eq!(
        only_spec(&requests(&bench)),
        (Some(json!({ "tools": {} })), None)
    );
}

/// MOD-51 LOW-6: over a read list with no box in it the body still says what the next probe runs
/// under, so a save over an empty list shows the new source, and an ignored overlay says why.
#[tokio::test]
async fn the_empty_list_shows_the_spec_in_force() {
    let (bench, mut section) = bench_with(&no_boxes().await).await;
    bench.key(&mut section, "s");
    bench.paste(&mut section, "{}");
    bench.key(&mut section, "ctrl-s");
    only_spec(&requests(&bench));
    let mut saved = snap_of(terraform_store()).await;
    saved.boxes.clear();
    bench.reply(&mut section, &StoreReply::Boxes(Box::new(saved)));

    assert!(!section.captures_input(), "the reply closes the editor");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("no box is registered for this user yet"),
        "{frame}"
    );
    assert!(
        frame.contains("probe spec: seed + stored overlay \u{b7} "),
        "the saved overlay is in force: {frame}"
    );

    let store = MemStore::demo();
    store.set_app_setting(spec::SETTING_KEY, json!(42));
    let mut ignored = snap_of(store).await;
    ignored.boxes.clear();
    feed(&bench, &mut section, &ignored);
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("probe spec: seed \u{b7} "), "{frame}");
    assert!(
        frame.contains(spec::SPEC_IGNORED),
        "the ignored overlay's sentence: {frame}"
    );
}

/// MOD-51 D6, F-3: before the first read and over a refused one `s` opens nothing, and the hint
/// offers only `r`.
#[tokio::test]
async fn s_does_nothing_before_the_first_read_or_over_a_refused_read() {
    let bench = SectionBench::new().await;
    let mut section = BoxesSection::new();
    assert_eq!(bench.key(&mut section, "s"), Handled::Consumed);
    assert!(!section.captures_input(), "not read yet");
    assert_eq!(bench.key_hint(&section), "r reload");

    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "boxes",
            message: "store unreachable".to_owned(),
        },
    );
    assert_eq!(bench.key(&mut section, "s"), Handled::Consumed);
    assert!(!section.captures_input(), "a refused read");
    assert_eq!(bench.key_hint(&section), "r reload");
    assert!(requests(&bench).is_empty());
}

/// MOD-51 D6, F-15: `ctrl-s` sends the parsed overlay under the token it opened on, even when
/// the text is unchanged (R-6 needs an unchanged save sent), and the hint says it is saving.
#[tokio::test]
async fn ctrl_s_sends_set_probe_spec_with_the_parsed_overlay_and_the_token() {
    let snapshot = snap_of(terraform_store()).await;
    let token = spec_token(&snapshot);
    let (bench, mut section) = bench_with(&snapshot).await;

    bench.key(&mut section, "s");
    bench.key(&mut section, "ctrl-s");

    assert_eq!(
        only_spec(&requests(&bench)),
        (Some(terraform_spec()), Some(token))
    );
    assert!(section.captures_input(), "open until the reply");
    let hint = bench.key_hint(&section);
    assert!(hint.contains("saving\u{2026}"), "{hint}");
}

/// MOD-51 D6: text that is not JSON is refused on the render side; the editor stays open over it
/// with `serde_json`'s sentence, and nothing is sent.
#[tokio::test]
async fn a_parse_error_keeps_the_spec_editor_open_and_sends_nothing() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "s");
    bench.paste(&mut section, r#"{"tools": "#);
    bench.key(&mut section, "ctrl-s");

    assert!(requests(&bench).is_empty());
    assert!(section.captures_input(), "the editor stays open");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("the overlay is not JSON: "), "{frame}");
    assert!(frame.contains(r#"{"tools":"#), "the text is kept: {frame}");
    assert!(!frame.contains("saving\u{2026}"), "{frame}");
}

/// MOD-51 D6: blank text over no stored row has nothing to clear, so `ctrl-s` closes the editor
/// without a request; whitespace is blank.
#[tokio::test]
async fn blank_over_no_row_closes_the_spec_editor_without_a_request() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "s");
    bench.key(&mut section, "ctrl-s");
    assert!(requests(&bench).is_empty(), "nothing to clear");
    assert!(!section.captures_input(), "back to browse");

    bench.key(&mut section, "s");
    bench.paste(&mut section, "   \n  ");
    bench.key(&mut section, "ctrl-s");
    assert!(requests(&bench).is_empty(), "whitespace is blank");
    assert!(!section.captures_input());
}

/// MOD-51 D6: blank text over a stored row clears it under the token it opened on.
#[tokio::test]
async fn blank_over_a_row_sends_a_clear_under_the_token() {
    let snapshot = snap_of(terraform_store()).await;
    let token = spec_token(&snapshot);
    let (bench, mut section) = bench_with(&snapshot).await;

    bench.key(&mut section, "s");
    clear_editor(&bench, &mut section, &terraform_text());
    bench.key(&mut section, "ctrl-s");

    assert_eq!(only_spec(&requests(&bench)), (None, Some(token)));
}

/// MOD-51 D6, MOD-7 D48: a plain read under an open spec editor replaces the snapshot and leaves
/// the text and the token alone.
#[tokio::test]
async fn a_plain_read_leaves_the_spec_editor_and_its_token_alone() {
    let opened = snap_of(terraform_store()).await;
    let t1 = spec_token(&opened);
    let (bench, mut section) = bench_with(&opened).await;

    bench.key(&mut section, "s");
    clear_editor(&bench, &mut section, &terraform_text());
    bench.paste(&mut section, "{}");
    feed(
        &bench,
        &mut section,
        &spec_at(&opened, t1 + chrono::Duration::seconds(5)),
    );

    assert!(section.captures_input(), "a read closes no editor");
    bench.key(&mut section, "ctrl-s");
    assert_eq!(
        only_spec(&requests(&bench)),
        (Some(json!({})), Some(t1)),
        "the token the editor opened on"
    );
}

/// MOD-51 D6, F-6(a): a spent token keeps the typed text, takes the current row's token (none
/// when the row is gone), and says `ctrl-s` retries.
#[tokio::test]
async fn boxes_stale_over_the_spec_editor_keeps_the_text_and_takes_the_new_token() {
    let opened = snap_of(terraform_store()).await;
    let t2 = spec_token(&opened) + chrono::Duration::seconds(5);
    let (bench, mut section) = bench_with(&opened).await;

    bench.key(&mut section, "s");
    clear_editor(&bench, &mut section, &terraform_text());
    bench.paste(&mut section, r#"{"gpu_vendors": []}"#);
    bench.key(&mut section, "ctrl-s");
    only_spec(&requests(&bench));

    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(spec_at(&opened, t2))),
    );
    assert!(section.captures_input(), "the editor stays open");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(r#"{"gpu_vendors": []}"#),
        "the typed text is kept: {frame}"
    );
    assert!(
        frame.contains("changed elsewhere since you opened it"),
        "{frame}"
    );
    assert!(frame.contains("Ctrl+s retries"), "{frame}");

    bench.key(&mut section, "ctrl-s");
    assert_eq!(
        only_spec(&requests(&bench)),
        (Some(json!({ "gpu_vendors": [] })), Some(t2)),
        "the current row's token"
    );

    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(spec_gone(&opened))),
    );
    assert!(section.captures_input(), "still open over a vanished row");
    bench.key(&mut section, "ctrl-s");
    assert_eq!(
        only_spec(&requests(&bench)),
        (Some(json!({ "gpu_vendors": [] })), None),
        "a gone row is retried as an insert"
    );
}

/// MOD-51 F-4: after the row vanished under the editor there is nothing left to clear, so blank
/// text closes it without a request (the store would refuse a clear with no token).
#[tokio::test]
async fn blank_after_the_row_vanished_closes_without_a_request() {
    let opened = snap_of(terraform_store()).await;
    let token = spec_token(&opened);
    let (bench, mut section) = bench_with(&opened).await;

    bench.key(&mut section, "s");
    clear_editor(&bench, &mut section, &terraform_text());
    bench.key(&mut section, "ctrl-s");
    assert_eq!(only_spec(&requests(&bench)), (None, Some(token)));

    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(spec_gone(&opened))),
    );
    assert!(section.captures_input(), "the stale reply keeps the editor");
    bench.key(&mut section, "ctrl-s");
    assert!(requests(&bench).is_empty(), "nothing left to clear");
    assert!(!section.captures_input(), "back to browse");
}

/// MOD-51 LOW-1 (amended at review: the live token decides the blank rule): an editor opened
/// over no row whose save met a row written meanwhile holds that row's token, so blank text
/// clears it under the token rather than closing.
#[tokio::test]
async fn blank_after_a_stale_reload_over_a_new_row_clears_under_its_token() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    let later = snap_of(terraform_store()).await;
    let token = spec_token(&later);

    bench.key(&mut section, "s");
    type_at(&bench, &mut section, "{}");
    bench.key(&mut section, "ctrl-s");
    assert_eq!(only_spec(&requests(&bench)), (Some(json!({})), None));

    bench.reply(&mut section, &StoreReply::BoxesStale(Box::new(later)));
    assert!(section.captures_input(), "the stale reply keeps the editor");
    clear_editor(&bench, &mut section, "{}");
    bench.key(&mut section, "ctrl-s");
    assert_eq!(
        only_spec(&requests(&bench)),
        (None, Some(token)),
        "the row the stale reply carried is cleared under its token"
    );
}

/// MOD-51 D6: a refused spec save keeps the editor over its text with the worker's sentence and
/// frees the next save.
#[tokio::test]
async fn a_refused_spec_save_keeps_the_editor_and_frees_the_next_save() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    let sentence =
        "constraint violated: box_probe_spec refused: tools: `bin/x` is not a bare tool name";

    bench.key(&mut section, "s");
    bench.paste(
        &mut section,
        r#"{"tools": {"x": {"kind": "path", "names": ["bin/x"]}}}"#,
    );
    bench.key(&mut section, "ctrl-s");
    only_spec(&requests(&bench));
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "set_probe_spec",
            message: sentence.to_owned(),
        },
    );

    assert!(section.captures_input(), "the editor stays open");
    let frame = bench.render_section(&section, 100);
    assert!(words(&frame).contains(sentence), "{frame}");
    assert!(!frame.contains("saving\u{2026}"), "{frame}");
    assert!(frame.contains("bin/x"), "the text is kept: {frame}");

    bench.key(&mut section, "ctrl-s");
    only_spec(&requests(&bench));
}

/// MOD-51 D6, D8: the `Boxes` that answers a spec save closes the editor and says the next `p`
/// re-probes; the section sends no probe itself.
#[tokio::test]
async fn the_reply_to_a_spec_save_closes_the_editor_with_the_reprobe_notice() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "s");
    bench.paste(&mut section, "{}");
    bench.key(&mut section, "ctrl-s");
    only_spec(&requests(&bench));
    bench.reply(
        &mut section,
        &StoreReply::Boxes(Box::new(snap_of(terraform_store()).await)),
    );

    assert!(!section.captures_input(), "the reply closes the editor");
    assert!(requests(&bench).is_empty(), "no probe is sent (D8)");
    let frame = bench.render_section(&section, 100);
    let notice = last_line(&frame);
    assert!(notice.contains("probe spec saved"), "{frame}");
    assert!(notice.contains("re-probes under it"), "{frame}");
    assert!(!frame.contains("saving\u{2026}"), "{frame}");
}

/// MOD-51 D6, F-5: a second spec save while the first is in flight sends nothing, and the notice
/// names the spec request.
#[tokio::test]
async fn a_second_spec_save_while_saving_sends_nothing() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "s");
    bench.paste(&mut section, "{}");
    bench.key(&mut section, "ctrl-s");
    bench.key(&mut section, "ctrl-s");

    only_spec(&requests(&bench));
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still saving the probe spec \u{2014} wait for the store's answer"),
        "{frame}"
    );
}

/// MOD-51 F-5, MOD-7 D56: no editor opens while either write is in flight, and the notice names
/// the write that is.
#[tokio::test]
async fn no_editor_opens_across_the_two_writes() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "s");
    bench.paste(&mut section, "{}");
    bench.key(&mut section, "ctrl-s");
    only_spec(&requests(&bench));
    bench.key(&mut section, "esc");
    for key in ["t", "e", "w", "s"] {
        bench.key(&mut section, key);
        assert!(!section.captures_input(), "{key} opened nothing");
        let frame = bench.render_section(&section, 100);
        assert!(
            frame.contains("still saving the probe spec \u{2014} wait for the store's answer"),
            "{key}: {frame}"
        );
    }
    assert!(requests(&bench).is_empty());

    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    only_edit(&requests(&bench));
    bench.key(&mut section, "esc");
    assert_eq!(bench.key(&mut section, "s"), Handled::Consumed);
    assert!(!section.captures_input(), "s opened nothing");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still saving the box \u{2014} wait for the store's answer"),
        "{frame}"
    );
}

/// MOD-51 F-6(b): a refused read over a spec editor opened over no box keeps the editor on
/// screen under the refusal, since it still takes the keys.
#[tokio::test]
async fn a_refused_read_keeps_the_spec_editor_visible() {
    let (bench, mut section) = bench_with(&no_boxes().await).await;

    bench.key(&mut section, "s");
    bench.paste(&mut section, r#"{"gpu_vendors": []}"#);
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "boxes",
            message: "store unreachable".to_owned(),
        },
    );

    assert!(section.captures_input(), "the editor stays open");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("boxes unavailable: store unreachable"),
        "{frame}"
    );
    assert!(
        frame.contains(r#"{"gpu_vendors": []}"#),
        "the editor is on screen: {frame}"
    );
}

/// MOD-51 D6: a `CONTROL` chord passes through an open spec editor, so `ctrl-c` still quits.
#[tokio::test]
async fn ctrl_c_passes_through_an_open_spec_editor() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "s");
    assert_eq!(bench.key(&mut section, "ctrl-c"), Handled::Pass);
    assert!(section.captures_input(), "the editor is still open");
}

/// D47, D51, D57: the demo box through the shell.
#[tokio::test]
async fn the_demo_box_renders() {
    let mut harness = boxes_over(MemStore::demo()).await;
    let frame = harness.render();

    for expected in [
        " Boxes ",
        "DESKTOP-HTUI (this box)",
        "Windows 10.0.26200 \u{b7} x86_64",
        "last probe",
        "probed under the current spec: no",
        "cargo 1.98.0, cmake, git 2.51.0, rustc 1.98.0",
        "probe spec: seed \u{b7} ",
    ] {
        assert!(frame.contains(expected), "`{expected}` in {frame}");
    }

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("demo", frame);
    });
}

/// PRD `:262`: two listed boxes with one hostname both carry the last eight hex digits of their
/// id, and only this box is marked.
#[tokio::test]
async fn two_boxes_with_one_hostname_carry_their_id_suffix() {
    let mut snapshot = snap_of(MemStore::demo()).await;
    let mut other = snapshot.boxes[0].clone();
    other.row.id = BoxId::from_uuid(Uuid::from_u128(1));
    snapshot.boxes.insert(0, other);
    let (bench, section) = bench_with(&snapshot).await;

    let frame = bench.render_section(&section, 100);
    let other_suffix = "DESKTOP-HTUI \u{2026}00000001";
    let this_suffix = format!(
        "DESKTOP-HTUI \u{2026}{}",
        &ids::BOX.to_string().replace('-', "")[24..]
    );
    // The list pane only: the detail pane's `host` row also says `(this box)`.
    let list: Vec<String> = frame
        .lines()
        .map(|line| line.chars().take(28).collect())
        .collect();
    let rows_with = |needle: &str| list.iter().filter(|row| row.contains(needle)).count();
    assert_eq!(rows_with(other_suffix), 1, "{frame}");
    assert_eq!(
        rows_with(&this_suffix[this_suffix.len() - 8..]),
        1,
        "{frame}"
    );
    assert_eq!(rows_with("(this box)"), 1, "one box is this one: {frame}");
    assert!(
        list.iter()
            .any(|row| row.contains(&this_suffix[this_suffix.len() - 8..])
                && row.contains("(this box)")),
        "the marker sits on this box's row: {frame}"
    );

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("two_boxes", frame);
    });
}

/// The demo world plus a container box `docker-here` on the fixture box. The container's id
/// (`from_u128(1)`) sorts before the machine's, so the store lists the container first and only
/// `tree_order` puts it under its parent.
fn parent_and_container() -> MemStore {
    let mut data = demo_data();
    let fixture = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    let mut container = fixture.clone();
    container.id = BoxId::from_uuid(Uuid::from_u128(1));
    container.hostname = "docker-here".to_owned();
    container.kind = BoxKind::Container;
    container.parent_box_id = Some(ids::BOX);
    container.os_family = None;
    data.boxes.push(container);
    MemStore::from_demo(data)
}

/// MOD-130 M4 P4: a container is listed under its machine, indented, and its detail names
/// `kind` and `parent`; a machine names `kind` alone.
#[tokio::test]
async fn a_container_box_is_listed_under_its_parent() {
    let snapshot = snap_of(parent_and_container()).await;
    assert_eq!(
        snapshot
            .boxes
            .iter()
            .map(|record| record.row.hostname.as_str())
            .collect::<Vec<_>>(),
        ["DESKTOP-HTUI", "docker-here"]
    );
    let (bench, mut section) = bench_with(&snapshot).await;

    let machine = bench.render_section(&section, 100);
    assert!(machine.contains("kind"), "{machine}");
    assert!(machine.contains("machine"), "{machine}");
    assert!(
        !machine.contains("parent "),
        "a machine has no parent row: {machine}"
    );

    bench.key(&mut section, "down");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("\u{2514} docker-here"), "{frame}");
    assert!(frame.contains("container"), "{frame}");
    assert!(
        frame.contains("parent") && frame.contains("DESKTOP-HTUI"),
        "{frame}"
    );

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("parent_and_container", frame);
    });
}

/// A container whose parent is not in the list is still indented, last, and says so.
#[tokio::test]
async fn a_container_of_an_unlisted_parent_says_not_listed() {
    let mut data = demo_data();
    let mut orphan = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    orphan.id = BoxId::from_uuid(Uuid::from_u128(1));
    orphan.hostname = "lost-box".to_owned();
    orphan.kind = BoxKind::Container;
    orphan.parent_box_id = Some(BoxId::from_uuid(Uuid::from_u128(99)));
    data.boxes.push(orphan);
    let snapshot = snap_of(MemStore::from_demo(data)).await;
    let (bench, mut section) = bench_with(&snapshot).await;

    bench.key(&mut section, "down");
    let frame = bench.render_section(&section, 100);

    assert!(frame.contains("\u{2514} lost-box"), "{frame}");
    assert!(frame.contains("(not listed)"), "{frame}");
}

/// F-G: offline, the read is refused with the worker's sentence, and the section says so.
#[tokio::test]
async fn offline_says_boxes_unavailable() {
    // `App::start` issues `ConnectionInfo`, and over a non-`Memory` backend that read reaches the
    // OS keyring without this guard.
    let _keyring = htui_store::testkit::mock_keyring().await;
    // The mirror outlives the harness: dropping the directory deletes it mid-test.
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = CacheStore::open(root.path(), "box-section", PgStore::schema_version())
        .await
        .expect("a fresh mirror");
    let mut harness = Harness::over_backend(Backend::Offline {
        cache,
        since: Some(Utc::now()),
    })
    .with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
        BoxesSection::new(),
    )])))
    // `offline · 3s` would age between the render and the next tick.
    .with_store_state("offline \u{b7} 0s", None);
    harness.settle().await;

    let frame = harness.render();
    assert!(frame.contains("boxes unavailable: "), "{frame}");
    assert!(frame.contains(DATABASE_UNREACHABLE), "{frame}");

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("offline", frame);
    });
}

/// D50: the tag editor's field and the dim line of every tag seen on a listed box.
#[tokio::test]
async fn the_tag_editor_renders() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("gpu, vulkan"), "{frame}");
    assert!(frame.contains("seen: cmake, gpu, msvc, rust"), "{frame}");

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("tag_editor", frame);
    });
}

/// D44: the quirks editor over two typed lines.
#[tokio::test]
async fn the_quirks_editor_renders() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "no admin rights\nuse the D: drive");

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("no admin rights"), "{frame}");
    assert!(frame.contains("use the D: drive"), "{frame}");
    assert!(bench.key_hint(&section).contains("Ctrl+s saves"));

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("quirks_editor", frame);
    });
}

/// D48: a stale reply over an open editor: the kept text and the `changed elsewhere` notice.
#[tokio::test]
async fn a_stale_editor_renders() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    let _ = requests(&bench);
    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(demo_at_version(5).await)),
    );

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("gpu, vulkan"), "{frame}");
    assert!(frame.contains("changed elsewhere"), "{frame}");

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("stale", frame);
    });
}

/// MOD-41 plan D10: the executor confirmation over the demo box.
#[tokio::test]
async fn the_executor_confirmation_renders() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "w");

    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains(
            "executor of `DESKTOP-HTUI`: `tui` \u{2192} `worker`? The TUI stops walking runs \
             here; `htui worker` must run on this box."
        ),
        "{frame}"
    );
    assert!(
        bench
            .key_hint(&section)
            .contains("y write \u{b7} n/Esc cancel")
    );

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("executor_confirm", frame);
    });
}

/// MOD-51 D6: the spec editor over the terraform overlay: the spec in force, the title, the
/// overlay pretty-printed, and the editor's keys.
#[tokio::test]
async fn the_spec_editor_renders() {
    let (bench, mut section) = bench_with(&snap_of(terraform_store()).await).await;
    bench.key(&mut section, "s");

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("\"terraform\": {"), "{frame}");
    assert!(frame.contains("blank clears"), "{frame}");

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("spec_editor", frame);
    });
}

/// MOD-51 LOW-6: Browse over a read list with no box in it: the message, the spec lines under
/// it, and the keys that still work.
#[tokio::test]
async fn the_empty_list_renders() {
    let (bench, section) = bench_with(&no_boxes().await).await;

    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("no box is registered for this user yet"),
        "{frame}"
    );
    assert!(frame.contains("probe spec: seed \u{b7} "), "{frame}");

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("no_boxes", frame);
    });
}

/// MOD-67 M6 D4: a stale quirks save names the save key in force as its retry.
#[tokio::test]
async fn a_rebound_save_key_is_named_after_a_stale_quirks_save() {
    let keys =
        htui::keys::load_str("version = 1\n[form]\nsave = \"f2\"\n").expect("the key file loads");
    let bench = SectionBench::new().await.with_keys(keys);
    let mut section = BoxesSection::new();
    feed(&bench, &mut section, &snap_of(MemStore::demo()).await);

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "no admin rights");
    bench.key(&mut section, "f2");
    only_edit(&requests(&bench));
    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(demo_at_version(5).await)),
    );

    let frame = bench.render_section(&section, 100);
    let words = frame.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        words.contains("reloaded; F2 retries against the current row"),
        "{frame}"
    );
}

// -------------------------------------------------------------------------------------------
// MOD-115 M3 (lane L-hier): the section on the kit. The list is a `kit::list`, the detail a
// `kit::form` whose open editor is the focused row, the notices `kit::text` lines and the empty
// states `kit::empty` with a next step; every hint and every sentence that names a key reads it
// from the keys in force.
// -------------------------------------------------------------------------------------------

/// `field.submit` and `field.cancel` moved (MOD-115 M3 C6): the editors' `Enter` and `Esc`.
const FIELD_REBOUND: &str = "version = 2\n[field]\nsubmit = [\"ctrl-t\"]\ncancel = [\"ctrl-o\"]\n";

/// `keys` loaded, or a panic naming the file.
fn rebound(file: &str) -> htui::keys::Keys {
    htui::keys::load_str(file).expect("the key file loads")
}

/// The section drawn into a `width`x30 buffer, for the styles a text frame cannot show.
fn drawn(bench: &SectionBench, section: &BoxesSection, width: u16) -> Buffer {
    let area = Rect::new(0, 0, width, 30);
    let mut terminal = Terminal::with_options(
        TestBackend::new(width, 30),
        TerminalOptions {
            viewport: Viewport::Fixed(area),
        },
    )
    .expect("a test terminal");
    let ctx = bench.ctx();
    terminal
        .draw(|frame| section.render(frame, frame.area(), &ctx))
        .expect("the section draws");
    terminal.backend().buffer().clone()
}

/// The text of row `y` of `buffer`.
fn row_text(buffer: &Buffer, y: u16) -> String {
    (0..buffer.area.width)
        .map(|x| buffer[(x, y)].symbol())
        .collect()
}

/// Every editor's hint names the field's own keys through its stack (MD-A, C6): the tag editor's
/// `Enter`/`Esc` (`views::CAPTURE`), and the line break and the way out of the quirks and probe
/// spec editors (`views::BOXES_EDITOR`), under the compiled keys and once `[field]` moves them.
#[tokio::test]
async fn the_editor_hints_name_the_field_keys_in_force() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "t");
    let hint = bench.key_hint(&section);
    assert!(
        hint.contains("Enter saves \u{b7} Esc cancels \u{b7} comma-separated"),
        "{hint}"
    );

    let bench = bench.with_keys(rebound(FIELD_REBOUND));
    let hint = bench.key_hint(&section);
    assert!(
        hint.contains("Ctrl+t saves \u{b7} Ctrl+o cancels \u{b7} comma-separated"),
        "{hint}"
    );
    bench.key(&mut section, "esc");

    bench.key(&mut section, "e");
    let hint = bench.key_hint(&section);
    assert!(
        hint.contains("Ctrl+s saves \u{b7} Ctrl+o cancels \u{b7} Ctrl+t breaks the line"),
        "{hint}"
    );
    assert!(
        !hint.contains("Enter") && !hint.contains("Esc"),
        "no literal key is left: {hint}"
    );
    bench.key(&mut section, "esc");

    bench.key(&mut section, "s");
    let hint = bench.key_hint(&section);
    assert!(
        hint.contains(
            "Ctrl+s saves \u{b7} Ctrl+o cancels \u{b7} Ctrl+t breaks the line \u{b7} blank clears"
        ),
        "{hint}"
    );
}

/// A stale tag save names `field.submit` in force as its retry (MD-A, D-5).
#[tokio::test]
async fn a_stale_tag_save_names_the_retry_key_in_force() {
    let bench = SectionBench::new().await.with_keys(rebound(FIELD_REBOUND));
    let mut section = BoxesSection::new();
    feed(&bench, &mut section, &snap_of(MemStore::demo()).await);
    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    only_edit(&requests(&bench));
    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(demo_at_version(5).await)),
    );

    let frame = words(&bench.render_section(&section, 100));
    assert!(
        frame.contains("reloaded; Ctrl+t retries against the current row"),
        "{frame}"
    );
    assert!(!frame.contains("Enter retries"), "{frame}");
}

/// `kit::list` and MOD-85: the selected box carries the gutter in the tab's accent and the band;
/// an open editor's row carries the form's marker; nothing else takes the accent.
#[tokio::test]
async fn the_list_and_the_editor_mark_their_rows_with_the_gutter() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes()).await).await;
    let accent = bench
        .ctx()
        .accent()
        .fg
        .expect("the Settings accent has a colour");
    let band = Theme::default().selected.bg.unwrap_or(Color::Reset);
    let accented = |buffer: &Buffer| -> Vec<(u16, u16)> {
        (0..buffer.area.height)
            .flat_map(|y| (0..buffer.area.width).map(move |x| (x, y)))
            .filter(|(x, y)| buffer[(*x, *y)].fg == accent)
            .collect()
    };

    let buffer = drawn(&bench, &section, 100);
    let marks = accented(&buffer);
    assert_eq!(marks.len(), 1, "the selected box alone: {marks:?}");
    let (x, y) = marks[0];
    assert_eq!((x, buffer[(x, y)].symbol()), (0, "\u{258c}"));
    assert!(
        row_text(&buffer, y).contains("(this box)"),
        "the first read selects this box"
    );
    assert_eq!(buffer[(1, y)].bg, band, "the row is in the band");

    bench.key(&mut section, "t");
    let buffer = drawn(&bench, &section, 100);
    let marks = accented(&buffer);
    assert!(
        marks
            .iter()
            .all(|(x, y)| buffer[(*x, *y)].symbol() == "\u{258c}"),
        "only gutters take the accent: {marks:?}"
    );
    assert_eq!(marks.len(), 2, "the box and the field: {marks:?}");
    assert!(
        marks
            .iter()
            .any(|(x, y)| *x > 0 && row_text(&buffer, *y).contains("declared tags")),
        "the tag editor's row is marked: {marks:?}"
    );
}

/// The empty states say what is missing and what to do next (MOD-115 audit item 2, MOD-83).
#[tokio::test]
async fn the_empty_states_carry_a_next_step() {
    let bench = SectionBench::new().await;
    let mut section = BoxesSection::new();
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("boxes not read yet"), "{frame}");
    assert!(frame.contains("r reads the boxes"), "{frame}");

    feed(&bench, &mut section, &no_boxes().await);
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("no box is registered for this user yet"),
        "{frame}"
    );
    assert!(
        frame.contains("a box is listed once htui connects from it"),
        "{frame}"
    );

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: box_settings::READ_NAME,
            message: "store unreachable".to_owned(),
        },
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("boxes unavailable: store unreachable"),
        "{frame}"
    );
    assert!(
        frame.contains("r asks again once the store answers"),
        "{frame}"
    );
}

/// MOD-83: the OS reads by its name, not by its column value.
#[tokio::test]
async fn the_os_reads_by_its_name() {
    let (bench, section) = bench_with(&snap_of(MemStore::demo()).await).await;
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("Windows 10.0.26200"), "{frame}");
    assert!(!frame.contains("windows"), "{frame}");
}

/// MOD-81: the section at 80 columns, through the shell.
#[tokio::test]
async fn the_section_at_80_columns() {
    let mut harness = boxes_over(MemStore::demo()).await.size(80, 24);
    harness.settle().await;
    let frame = harness.render();
    assert!(frame.contains("DESKTOP-HTUI (this box)"), "{frame}");
    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("demo_80", frame);
    });
}

/// MD-A, C5: the spec-saved notice names the probe key in force (`p` by default), and the probe
/// itself when the key is unbound, never a literal `p`.
#[tokio::test]
async fn the_spec_saved_notice_names_the_probe_key_in_force() {
    for (file, expected) in [
        (
            "version = 1\n",
            "probe spec saved \u{2014} the next p (or the next connect) re-probes under it",
        ),
        (
            "version = 1\n[settings.boxes]\nprobe = \"P\"\n",
            "probe spec saved \u{2014} the next P (or the next connect) re-probes under it",
        ),
        (
            "version = 1\n[settings.boxes]\nprobe = []\n",
            "probe spec saved \u{2014} the next probe (or the next connect) re-probes under it",
        ),
    ] {
        let bench = SectionBench::new().await.with_keys(rebound(file));
        let mut section = BoxesSection::new();
        feed(&bench, &mut section, &snap_of(MemStore::demo()).await);
        bench.key(&mut section, "s");
        bench.paste(&mut section, "{}");
        bench.key(&mut section, "ctrl-s");
        only_spec(&requests(&bench));
        bench.reply(
            &mut section,
            &StoreReply::Boxes(Box::new(snap_of(terraform_store()).await)),
        );
        let frame = bench.render_section(&section, 100);
        assert_eq!(last_line(&frame).trim(), expected, "{file}");
    }
}

/// The demo world plus `extra` more boxes of the demo user, `BOX-00` on, whose ids sort after the
/// fixture box's.
fn many_boxes(extra: u128) -> MemStore {
    let mut data = demo_data();
    let fixture = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    for n in 0..extra {
        let mut row = fixture.clone();
        row.id = BoxId::from_uuid(Uuid::from_u128(u128::MAX - extra + n));
        row.hostname = format!("BOX-{n:02}");
        data.boxes.push(row);
    }
    MemStore::from_demo(data)
}

/// MOD-115 M3 RV2: the list reports its scroll for the Settings pane's scrollbar, beside the
/// rows it was drawn into (RV1 M2's span), and keeps the selection in view. Boxes reported none,
/// so a list longer than the pane had no bar.
#[tokio::test]
async fn the_list_reports_its_scroll_for_the_pane() {
    let snapshot = snap_of(many_boxes(40)).await;
    let total = snapshot.boxes.len();
    assert!(total > 30, "more boxes than rows");
    let (bench, mut section) = bench_with(&snapshot).await;
    let _ = bench.render_section(&section, 100);
    let span = section.scroll().expect("a long list reports its scroll");
    assert_eq!((span.total, span.offset), (total, 0));
    let rows = span.rows.expect("the rect the list was drawn into");
    assert_eq!((rows.y, rows.height), (0, 30), "{rows:?}");

    for _ in 0..total {
        bench.key(&mut section, "j");
    }
    let frame = bench.render_section(&section, 100);
    let span = section.scroll().expect("the list scrolls");
    assert_eq!(
        span.offset,
        total - 30,
        "the selection is on the last row: {frame}"
    );
}

// -------------------------------------------------------------------------------------------
// MOD-179 M2: this box's code tools (M2-D1 to M2-D4). The latest rows, the plans and the
// outcomes are built by hand with made-up keys; the runtime half is `agent_worker`'s own.
// -------------------------------------------------------------------------------------------

/// One latest row for `key`, whose box probe key is `key` too.
fn latest(key: &str, latest: Result<&str, &str>) -> ToolLatest {
    ToolLatest {
        key: key.to_owned(),
        probe: key.to_owned(),
        latest: latest.map(str::to_owned).map_err(str::to_owned),
        read_at: DateTime::<Utc>::UNIX_EPOCH,
    }
}

/// The demo snapshot with `tools` (`(name, version)`; an empty version is presence-only) added
/// to this box's probed tools.
async fn demo_with_tools(tools: &[(&str, &str)]) -> BoxesSnapshot {
    let mut snapshot = snap_of(MemStore::demo()).await;
    let record = &mut snapshot.boxes[0];
    for (name, version) in tools {
        record.tools.push(BoxTool {
            box_id: record.row.id,
            name: (*name).to_owned(),
            version: (*version).to_owned(),
            path: format!("/usr/local/bin/{name}"),
            probed_at: DateTime::<Utc>::UNIX_EPOCH,
        });
    }
    snapshot
}

/// The two rows most cases read: `faketool` 1.0.0 is installed and 1.2.0 is out; `othertool` is
/// not installed.
fn two_rows() -> StoreReply {
    StoreReply::ToolVersions(vec![
        latest("faketool", Ok("1.2.0")),
        latest("othertool", Ok("2.0.0")),
    ])
}

/// A section over the demo box with `faketool` 1.0.0 probed and [`two_rows`] read.
async fn tools_bench() -> (SectionBench, BoxesSection) {
    let snapshot = demo_with_tools(&[("faketool", "1.0.0")]).await;
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.reply(&mut section, &two_rows());
    let _ = bench.drained();
    (bench, section)
}

/// A manager-route plan for `key`: `action`, from `installed` to 1.2.0.
fn tool_plan(key: &str, action: ToolAction, installed: Option<&str>) -> ToolPlan {
    ToolPlan {
        key: key.to_owned(),
        probe: key.to_owned(),
        action,
        installed: installed.map(str::to_owned),
        latest: "1.2.0".to_owned(),
        platform: "linux-x86_64".to_owned(),
        route: ToolRoute::Manager {
            manager: Manager::Mise,
            program: PathBuf::from("/usr/local/bin/mise"),
            steps: vec![vec![
                "mise".to_owned(),
                "use".to_owned(),
                "--global".to_owned(),
                format!("{key}@1.2.0"),
            ]],
            version: Some("1.2.0".to_owned()),
            index_digest: None,
        },
        license: Some("MIT".to_owned()),
        license_url: None,
        consent: None,
        planned_at: DateTime::<Utc>::UNIX_EPOCH,
    }
}

/// The frame a tool plan arrives in.
fn plan_frame(plan: &ToolPlan) -> StoreReply {
    StoreReply::Install(InstallFrame::ToolPlan(Box::new(plan.clone())))
}

/// A re-probe that found nothing in particular: the outcomes carry one, nobody reads it here.
fn some_probe() -> BoxProbe {
    BoxProbe {
        box_id: ids::BOX,
        os_version: String::new(),
        cpu: String::new(),
        ram_mb: None,
        gpu_present: false,
        gpu_vendor: None,
        tools: Vec::new(),
        probed_tags: Vec::new(),
        htui_version: String::new(),
        spec_digest: String::new(),
        probed_at: DateTime::<Utc>::UNIX_EPOCH,
    }
}

/// An install of `key` that the box probe confirmed at `version`.
fn installed(
    key: &str,
    action: ToolAction,
    version: &str,
    shadowed_by: Option<&str>,
) -> StoreReply {
    StoreReply::Install(InstallFrame::ToolDone(Box::new(ToolOutcome::Installed {
        key: key.to_owned(),
        action,
        version: version.to_owned(),
        tool: ProbedTool {
            name: key.to_owned(),
            version: version.to_owned(),
            path: format!("/usr/local/bin/{key}"),
        },
        probe: some_probe(),
        record: None,
        removed_versions: Vec::new(),
        shadowed_by: shadowed_by.map(str::to_owned),
    })))
}

/// An install of `key` the box probe did not confirm.
fn failed_install(
    key: &str,
    action: ToolAction,
    reason: &str,
    restored: Option<&str>,
) -> StoreReply {
    StoreReply::Install(InstallFrame::ToolDone(Box::new(ToolOutcome::Failed {
        key: key.to_owned(),
        action,
        reason: reason.to_owned(),
        probe: some_probe(),
        restored: restored.map(str::to_owned),
        record: None,
    })))
}

/// One progress frame.
fn progress(phase: InstallPhase, done: u64, total: Option<u64>) -> StoreReply {
    StoreReply::Install(InstallFrame::Progress { phase, done, total })
}

/// `c`, `i` on the first row, the plan, `y`: a running install of `faketool` (an update).
fn run_faketool(bench: &SectionBench, section: &mut BoxesSection) {
    bench.key(section, "c");
    bench.key(section, "i");
    bench.reply(
        section,
        &plan_frame(&tool_plan("faketool", ToolAction::Update, Some("1.0.0"))),
    );
    bench.key(section, "y");
    let _ = bench.drained();
}

/// M2-D1: the `code tools` row is this box's alone; another box's detail reads as before.
#[tokio::test]
async fn the_code_tools_row_shows_on_this_box_only() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes()).await).await;
    bench.reply(&mut section, &two_rows());

    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&host_row("DESKTOP-HTUI (this box)")),
        "{frame}"
    );
    assert!(frame.contains("code tools"), "{frame}");

    bench.key(&mut section, "k");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains(&host_row("SECOND-BOX")), "{frame}");
    assert!(!frame.contains("code tools"), "{frame}");
}

/// M2-D1: the summary counts the rows the box probe found and the ones with a newer release, and
/// names the key that lists them; `reading…` before the first read.
#[tokio::test]
async fn the_code_tools_summary_counts_installed_and_updates() {
    let snapshot = demo_with_tools(&[("faketool", "1.0.0")]).await;
    let (bench, mut section) = bench_with(&snapshot).await;
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&format!("{:<16}reading\u{2026}", "code tools")),
        "{frame}"
    );

    bench.reply(
        &mut section,
        &StoreReply::ToolVersions(vec![
            latest("faketool", Ok("1.2.0")),
            latest("othertool", Ok("2.0.0")),
            latest("thirdtool", Err("rate limited")),
            latest("fourthtool", Ok("0.1.0")),
        ]),
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&format!(
            "{:<16}1 of 4 installed \u{b7} 1 update \u{b7} c lists them",
            "code tools"
        )),
        "{frame}"
    );
}

/// M2-D2: a refused versions read is this section's to say: the row says why, and the shell
/// keeps it off the status line.
#[tokio::test]
async fn a_refused_versions_read_is_absorbed_and_shown_in_the_row() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "tool_versions",
            message: "no agent runtime".to_owned(),
        },
    );

    assert!(section.absorbs_failure("tool_versions"));
    assert!(!section.absorbs_failure("boxes"), "only the versions read");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&format!(
            "{:<16}unavailable: no agent runtime",
            "code tools"
        )),
        "{frame}"
    );
}

/// M2-D3: `c` opens the tools view over this box; on another box it says why not.
#[tokio::test]
async fn c_opens_the_tools_view_on_this_box_and_says_why_elsewhere() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes()).await).await;
    bench.reply(&mut section, &two_rows());

    bench.key(&mut section, "k");
    assert_eq!(bench.key(&mut section, "c"), Handled::Consumed);
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("code tools are listed for this box only"),
        "{frame}"
    );
    assert!(!frame.contains("code tools on"), "{frame}");

    bench.key(&mut section, "j");
    bench.key(&mut section, "c");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("code tools on DESKTOP-HTUI (this box)"),
        "{frame}"
    );
    assert!(
        !frame.contains(&host_row("DESKTOP-HTUI")),
        "the view replaces the detail: {frame}"
    );
    assert!(
        !section.captures_input(),
        "the tab still offers its section keys"
    );
}

/// M2-D1: one row per seed key, in reply order, with what is installed, the latest and a state
/// word: every word but `reading…`, which only a re-read draws.
#[tokio::test]
async fn the_tools_view_lists_every_row_with_its_state() {
    let snapshot = demo_with_tools(&[
        ("faketool", "1.0.0"),
        ("othertool", "2.0.0"),
        ("plaintool", ""),
        ("lonetool", "1.0.0"),
    ])
    .await;
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.reply(
        &mut section,
        &StoreReply::ToolVersions(vec![
            latest("faketool", Ok("1.2.0")),
            latest("othertool", Ok("2.0.0")),
            latest("plaintool", Ok("3.0.0")),
            latest("newtool", Ok("0.9.0")),
            latest("lonetool", Err("rate limited")),
            latest("gonetool", Err("offline")),
        ]),
    );
    bench.key(&mut section, "c");

    let frame = bench.render_section(&section, 100);
    let words = words(&frame);
    for expected in [
        "faketool 1.0.0 1.2.0 - update available",
        "othertool 2.0.0 2.0.0 - current",
        "plaintool \u{2014} 3.0.0 - installed",
        "newtool \u{2014} 0.9.0 - not installed",
        "lonetool 1.0.0 \u{2014} - latest unknown: rate limited",
        "gonetool \u{2014} \u{2014} - not installed \u{b7} latest unknown: offline",
    ] {
        assert!(words.contains(expected), "`{expected}` in {frame}");
    }
    let order: Vec<usize> = [
        "faketool",
        "othertool",
        "plaintool",
        "newtool",
        "lonetool",
        "gonetool",
    ]
    .iter()
    .map(|key| frame.find(key).expect("listed"))
    .collect();
    assert!(
        order.windows(2).all(|pair| pair[0] < pair[1]),
        "reply order: {frame}"
    );
    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("tools_view", frame);
    });

    // A re-read in flight: every row says so until the reply.
    bench.key(&mut section, "r");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        frame.matches("reading\u{2026}").count(),
        6,
        "every row is being read: {frame}"
    );
}

/// M2-D3: `i` pre-flights the highlighted row's key, once, and nothing else.
#[tokio::test]
async fn i_sends_one_tool_install_plan_for_the_highlighted_key() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "j");
    assert_eq!(bench.key(&mut section, "i"), Handled::Consumed);

    let sent = requests(&bench);
    assert!(
        matches!(sent.as_slice(), [StoreRequest::ToolInstallPlan { key }] if key == "othertool"),
        "{sent:?}"
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains("othertool \u{2014} 2.0.0 - planning\u{2026}"),
        "{frame}"
    );
}

/// M2-D4: `i` is refused locally, with no request, while a probe runs, while a save is in flight
/// and while this section's own install runs; each refusal says why.
#[tokio::test]
async fn i_while_probing_saving_or_installing_sends_nothing_and_says_why() {
    // Probing.
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "p");
    let _ = bench.drained();
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    assert!(requests(&bench).is_empty(), "nothing while probing");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("a probe is running; install afterwards"),
        "{frame}"
    );

    // Saving.
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "v");
    let _ = bench.drained();
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    assert!(requests(&bench).is_empty(), "nothing while saving");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still saving the worker level \u{2014} wait for the store's answer"),
        "{frame}"
    );

    // Installing.
    let (bench, mut section) = tools_bench().await;
    run_faketool(&bench, &mut section);
    bench.key(&mut section, "j");
    bench.key(&mut section, "i");
    assert!(requests(&bench).is_empty(), "nothing while installing");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("an install is already running"), "{frame}");
}

/// M2-D4: the plan opens the consent under the rows, in the plan's own words.
#[tokio::test]
async fn a_tool_plan_opens_the_consent_with_the_plans_own_lines() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    let plan = tool_plan("faketool", ToolAction::Update, Some("1.0.0"));
    bench.reply(&mut section, &plan_frame(&plan));

    let frame = bench.render_section(&section, 100);
    for line in plan.consent_lines() {
        assert!(frame.contains(&line), "`{line}` in {frame}");
    }
    assert_eq!(
        bench.key_hint(&section),
        "y update \u{b7} n/Esc cancel",
        "the consent's own keys"
    );
    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("tool_consent", frame);
    });
}

/// M2-D4: `y` sends back exactly the plan it was shown; `n` declines and sends nothing.
#[tokio::test]
async fn y_confirms_exactly_the_plan_and_n_declines() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    let plan = tool_plan("faketool", ToolAction::Update, Some("1.0.0"));
    bench.reply(&mut section, &plan_frame(&plan));
    let _ = bench.drained();
    // The consent swallows the section's own keys: the row under it cannot move.
    assert_eq!(bench.key(&mut section, "j"), Handled::Consumed);
    assert!(requests(&bench).is_empty());

    bench.key(&mut section, "y");
    let sent = requests(&bench);
    assert!(
        matches!(sent.as_slice(), [StoreRequest::ToolInstallConfirm { plan: sent }] if **sent == plan),
        "{sent:?}"
    );

    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    bench.reply(&mut section, &plan_frame(&plan));
    let _ = bench.drained();
    bench.key(&mut section, "n");
    assert!(requests(&bench).is_empty());
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("install declined"), "{frame}");
    assert!(!frame.contains(&plan.consent_lines()[0]), "{frame}");
}

/// M2-D4: progress moves the running row's cell, and `x` sends one `InstallCancel`.
#[tokio::test]
async fn progress_moves_the_row_and_x_sends_install_cancel() {
    let (bench, mut section) = tools_bench().await;
    run_faketool(&bench, &mut section);
    bench.reply(&mut section, &progress(InstallPhase::Running, 1, Some(2)));

    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains("faketool 1.0.0 1.2.0 - running 50%"),
        "{frame}"
    );
    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("tool_running", frame);
    });

    bench.key(&mut section, "x");
    assert!(
        matches!(requests(&bench).as_slice(), [StoreRequest::InstallCancel]),
        "one cancel"
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains("faketool 1.0.0 1.2.0 - cancelling\u{2026}"),
        "{frame}"
    );

    // Back in Browse the summary row shows the phase cell, and `x` still cancels.
    bench.key(&mut section, "esc");
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains("code tools faketool cancelling\u{2026}"),
        "{frame}"
    );
    bench.key(&mut section, "x");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::InstallCancel]
    ));
}

/// An agent install's plan, as Settings > Agents' pre-flight answers it: every value made up.
fn agent_plan() -> InstallPlan {
    InstallPlan {
        agent_id: AgentId::new(),
        agent_name: "declared".to_owned(),
        tool: "demo_server".to_owned(),
        registry_id: "demo-acp".to_owned(),
        registry_name: "Demo".to_owned(),
        version: "1.2.3".to_owned(),
        platform: "linux-x86_64".to_owned(),
        archive_url: "http://127.0.0.1:1/archive.zip".to_owned(),
        format: ArchiveFormat::Zip,
        content_length: None,
        sha256: None,
        cmd: "./demo_server".to_owned(),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        license: None,
        license_url: None,
        root: PathBuf::from("/tmp/htui-agents"),
        install_dir: PathBuf::from("/tmp/htui-agents/demo-acp/1.2.3"),
        existing_versions: Vec::new(),
        available_bytes: None,
        need_bytes: None,
        args_differ: false,
        consent: None,
        recorded: None,
        registry_cached_age_secs: None,
        planned_at: DateTime::<Utc>::UNIX_EPOCH,
    }
}

/// An agent install's end: a re-probe that kept the stored row.
fn agent_done() -> InstallOutcome {
    InstallOutcome::Failed {
        record: InstallRecord {
            sha256: "ab".repeat(32),
            published: false,
            archive: "http://127.0.0.1:1/archive.zip".to_owned(),
            platform: "linux-x86_64".to_owned(),
            installed_at: DateTime::<Utc>::UNIX_EPOCH,
        },
        version: "1.2.3".to_owned(),
        status: ProbeStatus::Missing,
        stderr_tail: None,
        restored: None,
        probe: ProbeOutcome::Kept {
            reason: "kept for the test",
        },
    }
}

/// The manual steps a plan that failed on the network leaves.
fn manual_steps() -> ManualSteps {
    ManualSteps {
        registry_url: "https://example.invalid/releases".to_owned(),
        id: "faketool".to_owned(),
        platform: "linux-x86_64".to_owned(),
        version: Some("1.2.0".to_owned()),
        unpack_into: PathBuf::from("/opt/htui/tools/faketool/1.2.0"),
        cmd: Some("faketool".to_owned()),
        override_key: "HTUI_TOOL_FAKETOOL".to_owned(),
    }
}

/// The frame a plan that failed on the network arrives in.
fn network_failure(steps: &ManualSteps) -> StoreReply {
    StoreReply::Install(InstallFrame::Failed {
        message: "the release could not be read".to_owned(),
        manual: Some(Box::new(steps.clone())),
    })
}

/// MOD-131 M4 P60 (M2-D4 both ways): a target install's own frames, its plan and its end, are
/// Settings › Targets'; they leave the tools view alone, with the question open or an install
/// running.
#[tokio::test]
async fn a_target_installs_frames_leave_the_tools_view_alone() {
    let plan = agent_plan();
    let target_plan = htui_agent::install::target::TargetInstallPlan {
        target: htui_core::model::TargetId::new(),
        target_name: "devbox".to_owned(),
        place: "dev.example".to_owned(),
        home: PathBuf::from("/home/ci"),
        plan: plan.clone(),
    };
    let target_done = htui_agent::install::target::TargetInstallDone {
        target: target_plan.target,
        target_name: "devbox".to_owned(),
        agent_name: plan.agent_name.clone(),
        remote: htui_agent::install::target::RemoteInstallOutcome::Installed {
            record: InstallRecord {
                sha256: "ab".repeat(32),
                published: true,
                archive: plan.archive_url.clone(),
                platform: plan.platform.clone(),
                installed_at: DateTime::<Utc>::UNIX_EPOCH,
            },
            version: plan.version.clone(),
            dir: plan.install_dir.clone(),
            status: ProbeStatus::Ready,
            removed_versions: Vec::new(),
            digest_changed: false,
        },
        verdict: Ok(Some(ProbeStatus::Ready)),
    };
    let target_frames = [
        StoreReply::Install(InstallFrame::TargetPlan(Box::new(target_plan))),
        StoreReply::Install(InstallFrame::TargetDone(Box::new(target_done))),
    ];

    // Pending: the question stays open, and `y` still confirms it.
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    let tool = tool_plan("faketool", ToolAction::Update, Some("1.0.0"));
    bench.reply(&mut section, &plan_frame(&tool));
    let _ = bench.drained();
    let before = bench.render_section(&section, 100);
    for frame in &target_frames {
        bench.reply(&mut section, frame);
    }
    assert_eq!(bench.render_section(&section, 100), before);
    assert!(requests(&bench).is_empty());
    bench.key(&mut section, "y");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::ToolInstallConfirm { .. }]
    ));

    // Running: the row keeps its progress cell and nothing is read again.
    let (bench, mut section) = tools_bench().await;
    run_faketool(&bench, &mut section);
    bench.reply(
        &mut section,
        &progress(InstallPhase::Downloading, 10, Some(100)),
    );
    let before = bench.render_section(&section, 100);
    for frame in &target_frames {
        bench.reply(&mut section, frame);
    }
    assert_eq!(bench.render_section(&section, 100), before);
    assert!(requests(&bench).is_empty());
}

/// M2-D4 (M1 R1b in reverse): an agent install's frames never touch Boxes, idle, with a consent
/// open or with manual steps on screen.
#[tokio::test]
async fn an_agent_installs_frames_leave_the_tools_view_alone() {
    let agent_frames = || {
        [
            StoreReply::Install(InstallFrame::Plan(Box::new(agent_plan()))),
            progress(InstallPhase::Downloading, 10, Some(100)),
            StoreReply::Install(InstallFrame::Cancelling),
            StoreReply::Install(InstallFrame::Failed {
                message: "an agent's install failed".to_owned(),
                manual: None,
            }),
            StoreReply::Install(InstallFrame::Failed {
                message: "an agent's registry could not be read".to_owned(),
                manual: Some(Box::new(manual_steps())),
            }),
            StoreReply::Install(InstallFrame::Cancelled),
            StoreReply::Install(InstallFrame::Done(Box::new(agent_done()))),
        ]
    };

    // Manual: the steps stay on screen.
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    bench.reply(&mut section, &network_failure(&manual_steps()));
    let _ = bench.drained();
    let before = bench.render_section(&section, 100);
    assert!(before.contains("the release could not be read"), "{before}");
    for frame in agent_frames() {
        bench.reply(&mut section, &frame);
    }
    assert_eq!(bench.render_section(&section, 100), before);
    assert!(requests(&bench).is_empty());

    // Idle.
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    let before = bench.render_section(&section, 100);
    for frame in agent_frames() {
        bench.reply(&mut section, &frame);
    }
    assert_eq!(bench.render_section(&section, 100), before);
    assert!(requests(&bench).is_empty());

    // Pending: the consent stays open.
    bench.key(&mut section, "i");
    let plan = tool_plan("faketool", ToolAction::Update, Some("1.0.0"));
    bench.reply(&mut section, &plan_frame(&plan));
    let _ = bench.drained();
    let before = bench.render_section(&section, 100);
    for frame in agent_frames() {
        bench.reply(&mut section, &frame);
    }
    // A plan for nobody here: not this section's `Planning`.
    bench.reply(
        &mut section,
        &plan_frame(&tool_plan("othertool", ToolAction::Install, None)),
    );
    assert_eq!(bench.render_section(&section, 100), before);
    assert!(requests(&bench).is_empty());
    bench.key(&mut section, "y");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::ToolInstallConfirm { .. }]
    ));
}

/// The re-reads a finished install sends: the boxes, the versions from the cache and, because the
/// install just changed what is on the box, the readiness read again (`ready_refresh`); a re-read
/// in Browse serves both from the cache.
#[track_caller]
fn assert_rereads(sent: &[StoreRequest], ready_refresh: bool) {
    assert!(
        matches!(
            sent,
            [
                StoreRequest::Boxes,
                StoreRequest::ToolVersions { refresh: false },
                StoreRequest::BundleReadiness { refresh }
            ] if *refresh == ready_refresh
        ),
        "{sent:?}"
    );
}

/// M2-D4: `ToolDone` says what was installed, then re-reads the boxes and the versions.
#[tokio::test]
async fn tool_done_says_installed_and_rereads_boxes_and_versions() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "j");
    bench.key(&mut section, "i");
    bench.reply(
        &mut section,
        &plan_frame(&tool_plan("othertool", ToolAction::Install, None)),
    );
    bench.key(&mut section, "y");
    let _ = bench.drained();

    bench.reply(
        &mut section,
        &installed("othertool", ToolAction::Install, "2.0.0", None),
    );
    assert_rereads(&requests(&bench), true);
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("installed othertool 2.0.0"), "{frame}");
}

/// M2-D4: an update says so.
#[tokio::test]
async fn tool_done_says_updated_and_rereads_boxes_and_versions() {
    let (bench, mut section) = tools_bench().await;
    run_faketool(&bench, &mut section);

    bench.reply(
        &mut section,
        &installed("faketool", ToolAction::Update, "1.2.0", None),
    );
    assert_rereads(&requests(&bench), true);
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("updated faketool 1.2.0"), "{frame}");
}

/// M2-D4: a failure names the verb, the reason and the version a rollback restored.
#[tokio::test]
async fn a_failed_tool_install_says_what_was_restored() {
    let (bench, mut section) = tools_bench().await;
    run_faketool(&bench, &mut section);

    bench.reply(
        &mut section,
        &failed_install(
            "faketool",
            ToolAction::Update,
            "the probe found no faketool",
            Some("1.0.0"),
        ),
    );
    assert_rereads(&requests(&bench), true);
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame)
            .contains("update of faketool failed: the probe found no faketool; 1.0.0 restored"),
        "{frame}"
    );
}

/// M2-D4: an install a copy earlier on `PATH` shadows says where that copy is.
#[tokio::test]
async fn a_shadowed_install_names_the_other_copy() {
    let (bench, mut section) = tools_bench().await;
    run_faketool(&bench, &mut section);

    bench.reply(
        &mut section,
        &installed(
            "faketool",
            ToolAction::Update,
            "1.0.0",
            Some("/usr/bin/faketool"),
        ),
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains(
            "updated faketool 1.0.0; another copy comes first on PATH: /usr/bin/faketool"
        ),
        "{frame}"
    );
}

/// M2-D4: a refused plan request (the claim held by an agent install, no runtime) is the shell's
/// sentence; the section returns to a state a second `i` starts from.
#[tokio::test]
async fn a_refused_tool_plan_returns_to_idle() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    let _ = bench.drained();
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "tool_install_plan",
            message: "an install is already running".to_owned(),
        },
    );

    let frame = bench.render_section(&section, 100);
    assert!(!frame.contains("planning\u{2026}"), "{frame}");
    bench.key(&mut section, "i");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::ToolInstallPlan { .. }]
    ));
}

/// M2-D2b: `r` in the tools view reads every key again; MOD-128 M2 T5: the readiness too.
#[tokio::test]
async fn r_in_the_tools_view_asks_for_a_fresh_read() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "r");
    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [
                StoreRequest::Boxes,
                StoreRequest::ToolVersions { refresh: true },
                StoreRequest::BundleReadiness { refresh: true }
            ]
        ),
        "{sent:?}"
    );
}

/// M2-D2b: `r` in Browse recovers lost replies, network-free inside the cache's lifetime.
#[tokio::test]
async fn r_in_browse_reads_from_the_cache() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "r");
    assert_rereads(&requests(&bench), false);
}

/// M2-D4: `p` is refused while a code tool install runs, as Agents' probe is.
#[tokio::test]
async fn p_while_a_tool_install_runs_is_refused() {
    let (bench, mut section) = tools_bench().await;
    run_faketool(&bench, &mut section);
    bench.key(&mut section, "esc");
    bench.key(&mut section, "p");

    assert!(requests(&bench).is_empty());
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("an install is running; probe afterwards"),
        "{frame}"
    );
}

/// M2-D3: `Esc` returns from the tools view to the detail.
#[tokio::test]
async fn esc_leaves_the_tools_view() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    assert_eq!(bench.key(&mut section, "esc"), Handled::Consumed);

    let frame = bench.render_section(&section, 100);
    assert!(!frame.contains("code tools on"), "{frame}");
    assert!(
        frame.contains(&host_row("DESKTOP-HTUI (this box)")),
        "{frame}"
    );
}

/// M2-D3: one act installs or updates, and the hint says which by the highlighted row.
#[tokio::test]
async fn the_tools_hint_says_install_or_update_by_row() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    let hint = bench.key_hint(&section);
    assert!(hint.contains("i update"), "faketool is installed: {hint}");
    assert!(hint.contains("Esc back"), "{hint}");

    bench.key(&mut section, "j");
    let hint = bench.key_hint(&section);
    assert!(hint.contains("i install"), "othertool is not: {hint}");
}

/// M2-D3: every chord comes from the keys in force: a rebound `tools` opens the view, the old
/// one does not, and the summary names the new one.
#[tokio::test]
async fn a_rebound_tools_key_opens_the_view() {
    let snapshot = demo_with_tools(&[("faketool", "1.0.0")]).await;
    let bench = SectionBench::new()
        .await
        .with_keys(rebound("version = 2\n[settings.boxes]\ntools = [\"T\"]\n"));
    let mut section = BoxesSection::new();
    feed(&bench, &mut section, &snapshot);
    bench.reply(&mut section, &two_rows());

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("T lists them"), "{frame}");
    bench.key(&mut section, "c");
    assert!(
        !bench
            .render_section(&section, 100)
            .contains("code tools on")
    );
    bench.key(&mut section, "T");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("code tools on DESKTOP-HTUI (this box)"),
        "{frame}"
    );
}

/// M2-D4: a plan that lands while an editor is open does not close it under the typing; the
/// question waits, the hint and the summary row say so (R1a L2), and `c` shows it once the editor
/// is closed, over the row it was planned for.
#[tokio::test]
async fn a_tool_plan_waits_behind_an_open_editor() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "j");
    bench.key(&mut section, "i");
    bench.key(&mut section, "esc");
    bench.key(&mut section, "t");
    let plan = tool_plan("othertool", ToolAction::Install, None);
    bench.reply(&mut section, &plan_frame(&plan));
    let _ = bench.drained();

    assert!(section.captures_input(), "the tag editor is still open");
    let hint = bench.key_hint(&section);
    assert!(hint.contains("an install question waits"), "{hint}");
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame)
            .contains("code tools install of othertool waits for an answer \u{b7} c shows it"),
        "{frame}"
    );

    bench.key(&mut section, "esc");
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame)
            .contains("code tools install of othertool waits for an answer \u{b7} c shows it"),
        "{frame}"
    );
    bench.key(&mut section, "c");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains(&plan.consent_lines()[0]), "{frame}");
    assert!(
        !bench.key_hint(&section).contains("question waits"),
        "the question is on screen"
    );
    // Declined, the hint follows the highlighted row: othertool, which `i` installs.
    bench.key(&mut section, "n");
    let hint = bench.key_hint(&section);
    assert!(hint.contains("i install"), "{hint}");
}

/// M2-D4: `y` confirms a plan that waited behind an editor.
#[tokio::test]
async fn a_plan_that_waited_behind_an_editor_is_confirmed_by_y() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    bench.key(&mut section, "esc");
    bench.key(&mut section, "t");
    let plan = tool_plan("faketool", ToolAction::Update, Some("1.0.0"));
    bench.reply(&mut section, &plan_frame(&plan));
    let _ = bench.drained();

    bench.key(&mut section, "esc");
    bench.key(&mut section, "c");
    bench.key(&mut section, "y");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::ToolInstallConfirm { .. }]
    ));
}

/// M2-D4: a plan that failed on the network leaves its manual steps under the rows, its sentence
/// first; `Esc` leaves the view and drops them.
#[tokio::test]
async fn a_network_plan_failure_shows_the_manual_steps() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    let steps = ManualSteps {
        registry_url: "https://example.invalid/releases".to_owned(),
        id: "faketool".to_owned(),
        platform: "linux-x86_64".to_owned(),
        version: Some("1.2.0".to_owned()),
        unpack_into: PathBuf::from("/opt/htui/tools/faketool/1.2.0"),
        cmd: Some("faketool".to_owned()),
        override_key: "HTUI_TOOL_FAKETOOL".to_owned(),
    };
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Failed {
            message: "the release could not be read".to_owned(),
            manual: Some(Box::new(steps.clone())),
        }),
    );

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("the release could not be read"), "{frame}");
    // A long step wraps in the pane, so the frame is read as words.
    for line in steps.lines() {
        assert!(words(&frame).contains(&words(&line)), "`{line}` in {frame}");
    }
    assert!(!frame.contains("planning\u{2026}"), "{frame}");

    bench.key(&mut section, "esc");
    bench.key(&mut section, "c");
    let frame = bench.render_section(&section, 100);
    assert!(!frame.contains("the release could not be read"), "{frame}");
}

/// R1a M1: a plan that fails on the network after the user left the tools view opens the view
/// over the steps, the row it was planned for highlighted.
#[tokio::test]
async fn a_network_plan_failure_after_leaving_the_view_shows_the_manual_steps() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "j");
    bench.key(&mut section, "i");
    bench.key(&mut section, "esc");
    let steps = manual_steps();
    bench.reply(&mut section, &network_failure(&steps));

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("code tools on"), "{frame}");
    assert!(frame.contains("the release could not be read"), "{frame}");
    for line in steps.lines() {
        assert!(words(&frame).contains(&words(&line)), "`{line}` in {frame}");
    }
    assert!(
        bench.key_hint(&section).contains("i install"),
        "the cursor is on othertool's row: {}",
        bench.key_hint(&section)
    );
}

/// R1a M1: behind an open editor the failure is a notice that names the tools key; the editor
/// keeps its text, and the key shows the steps once it is closed.
#[tokio::test]
async fn a_network_plan_failure_behind_an_editor_names_the_tools_key() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    bench.key(&mut section, "esc");
    bench.key(&mut section, "t");
    let steps = manual_steps();
    bench.reply(&mut section, &network_failure(&steps));

    assert!(section.captures_input(), "the tag editor is still open");
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains("the release could not be read; c shows the manual steps"),
        "{frame}"
    );
    // Closing the editor clears its notice; the row still says the steps wait.
    bench.key(&mut section, "esc");
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains("code tools manual steps wait \u{b7} c shows them"),
        "{frame}"
    );
    bench.key(&mut section, "c");
    let frame = bench.render_section(&section, 100);
    for line in steps.lines() {
        assert!(words(&frame).contains(&words(&line)), "`{line}` in {frame}");
    }
}

/// R1a M1: the notice names the tools key in force.
#[tokio::test]
async fn a_network_plan_failure_behind_an_editor_names_a_rebound_tools_key() {
    let snapshot = demo_with_tools(&[("faketool", "1.0.0")]).await;
    let bench = SectionBench::new()
        .await
        .with_keys(rebound("version = 2\n[settings.boxes]\ntools = [\"T\"]\n"));
    let mut section = BoxesSection::new();
    feed(&bench, &mut section, &snapshot);
    bench.reply(&mut section, &two_rows());
    bench.key(&mut section, "T");
    bench.key(&mut section, "i");
    bench.key(&mut section, "esc");
    bench.key(&mut section, "t");
    bench.reply(&mut section, &network_failure(&manual_steps()));

    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains("the release could not be read; T shows the manual steps"),
        "{frame}"
    );
}

/// R1a L3: the reply to a save in flight closes its editor, not the notice a finished install
/// left meanwhile.
#[tokio::test]
async fn a_save_reply_keeps_the_install_notice() {
    let (bench, mut section) = tools_bench().await;
    let snapshot = demo_with_tools(&[("faketool", "1.0.0")]).await;
    run_faketool(&bench, &mut section);
    bench.key(&mut section, "esc");
    bench.key(&mut section, "v");
    assert!(
        matches!(
            requests(&bench).as_slice(),
            [StoreRequest::SetBoxLogLevel { .. }]
        ),
        "a level save in flight"
    );
    bench.reply(
        &mut section,
        &installed("faketool", ToolAction::Update, "1.2.0", None),
    );
    let _ = bench.drained();

    feed(&bench, &mut section, &snapshot);
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("updated faketool 1.2.0"), "{frame}");
    assert!(
        !bench.key_hint(&section).contains("saving"),
        "the save was answered: {}",
        bench.key_hint(&section)
    );
}

/// R1a L4: the Browse hint offers the tools key, and the cancel key while an install runs; the
/// running tools view's hint offers reload.
#[tokio::test]
async fn the_hints_offer_tools_cancel_and_reload_where_they_work() {
    let (bench, mut section) = tools_bench().await;
    let hint = bench.key_hint(&section);
    assert!(hint.contains("c tools"), "{hint}");
    assert!(!hint.contains("x cancel"), "nothing to cancel: {hint}");

    run_faketool(&bench, &mut section);
    let hint = bench.key_hint(&section);
    assert!(hint.contains("r reload"), "{hint}");
    assert!(hint.contains("x cancel"), "{hint}");

    bench.key(&mut section, "esc");
    let hint = bench.key_hint(&section);
    assert!(hint.contains("x cancel install"), "{hint}");
    assert!(hint.contains("c tools"), "{hint}");
}

/// The frame a refused `InstallCancel` answers: nothing was left to stop.
fn refused_cancel() -> StoreReply {
    StoreReply::Failed {
        request: "install_cancel",
        message: "no install is running".to_owned(),
    }
}

/// R1a L5: a refused cancel ends this section's own stream, running or planned, and leaves a
/// state it does not own alone: idle, or a question an agent's cancel shares the name with.
#[tokio::test]
async fn a_refused_cancel_ends_only_this_sections_stream() {
    // Running: back to a row a second `i` updates.
    let (bench, mut section) = tools_bench().await;
    run_faketool(&bench, &mut section);
    bench.reply(&mut section, &refused_cancel());
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains("faketool 1.0.0 1.2.0 - update available"),
        "{frame}"
    );
    assert!(bench.key_hint(&section).contains("i update"));

    // Planning: a second `i` plans again.
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    let _ = bench.drained();
    bench.reply(&mut section, &refused_cancel());
    assert!(
        !bench
            .render_section(&section, 100)
            .contains("planning\u{2026}")
    );
    bench.key(&mut section, "i");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::ToolInstallPlan { .. }]
    ));

    // Idle: nothing moves.
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    let before = bench.render_section(&section, 100);
    bench.reply(&mut section, &refused_cancel());
    assert_eq!(bench.render_section(&section, 100), before);

    // Pending: the question stays, and `y` still confirms it.
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    let plan = tool_plan("faketool", ToolAction::Update, Some("1.0.0"));
    bench.reply(&mut section, &plan_frame(&plan));
    let _ = bench.drained();
    let before = bench.render_section(&section, 100);
    bench.reply(&mut section, &refused_cancel());
    assert_eq!(bench.render_section(&section, 100), before);
    bench.key(&mut section, "y");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::ToolInstallConfirm { .. }]
    ));
}

/// R1a L5: a refused confirm (the claim taken meanwhile) returns the running row to idle; the
/// sentence is the shell's, and a second `i` plans again.
#[tokio::test]
async fn a_refused_tool_confirm_returns_to_idle() {
    let (bench, mut section) = tools_bench().await;
    run_faketool(&bench, &mut section);
    assert!(
        bench
            .render_section(&section, 100)
            .contains("planning\u{2026}")
    );
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "tool_install_confirm",
            message: "an install is already running".to_owned(),
        },
    );

    let frame = bench.render_section(&section, 100);
    assert!(!frame.contains("planning\u{2026}"), "{frame}");
    assert!(
        words(&frame).contains("faketool 1.0.0 1.2.0 - update available"),
        "{frame}"
    );
    bench.key(&mut section, "i");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::ToolInstallPlan { .. }]
    ));
}

// -------------------------------------------------------------------------------------------
// MOD-128 M2 T5: the `ready` cell of the code tools list. The catalogue ties a row to its entry
// (`install` equals the row's seed key), so these cases name the bundled keys; the runner's own
// read is `htui-agent`'s and `agent_worker`'s.
// -------------------------------------------------------------------------------------------

/// One entry's status: `readiness`, `detail` beside it, nothing else worth a case here.
fn ready_status(key: &str, readiness: Readiness, detail: &str) -> EntryStatus {
    EntryStatus {
        key: key.to_owned(),
        readiness,
        installed: Some("1.0.0".to_owned()),
        path: Some(format!("/usr/local/bin/{key}")),
        daemon_version: None,
        llm: LlmSeen::NotProbed,
        detail: detail.to_owned(),
        read_at: DateTime::<Utc>::UNIX_EPOCH,
    }
}

/// The reply a readiness read answers with.
fn ready_reply(rows: Vec<EntryStatus>) -> StoreReply {
    StoreReply::BundleReadiness(rows)
}

/// The readiness request's own name, the one a refusal of it carries.
fn ready_name() -> &'static str {
    StoreRequest::BundleReadiness { refresh: false }.name()
}

/// A section over the demo box with the bundled `gortex` and `graphify` probed and the latest
/// versions of those two and a made-up `faketool` (no catalogue entry installs it) read; the
/// readiness has not answered.
async fn ready_bench() -> (SectionBench, BoxesSection) {
    let snapshot = demo_with_tools(&[("gortex", "0.64.11"), ("graphify", "0.9.63")]).await;
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.reply(
        &mut section,
        &StoreReply::ToolVersions(vec![
            latest("gortex", Ok("0.64.11")),
            latest("graphify", Ok("0.9.63")),
            latest("faketool", Ok("1.2.0")),
        ]),
    );
    let _ = bench.drained();
    (bench, section)
}

/// The three rows' readiness: `gortex` ready, `graphify` with its daemon-less probe saying
/// `not running` (a made-up stderr tail), and no row for `faketool`.
fn ready_rows() -> StoreReply {
    ready_reply(vec![
        ready_status("gortex", Readiness::Ready, ""),
        ready_status(
            "graphify",
            Readiness::NotRunning,
            "daemon not reachable: no socket",
        ),
    ])
}

/// The tools view's frame, at the width the other cases draw.
fn tools_frame(bench: &SectionBench, section: &BoxesSection) -> String {
    bench.render_section(section, 100)
}

/// T5: a row whose seed key some catalogue entry installs says that entry's state word in a
/// `ready` cell, and a row no entry installs says `-`.
#[tokio::test]
async fn a_tools_row_with_an_entry_shows_its_ready_word() {
    let (bench, mut section) = ready_bench().await;
    bench.reply(&mut section, &ready_rows());
    bench.key(&mut section, "c");

    let frame = tools_frame(&bench, &section);
    let words = words(&frame);
    for expected in [
        "gortex 0.64.11 0.64.11 ready current",
        "graphify 0.9.63 0.9.63 not running current",
        "faketool \u{2014} 1.2.0 - not installed",
    ] {
        assert!(words.contains(expected), "`{expected}` in {frame}");
    }
}

/// T5: the cell is one more column: the existing three keep their cells and the state word is
/// unchanged, and `tool_summary`'s line over the same read says what it said before.
#[tokio::test]
async fn the_ready_cell_leaves_the_summary_and_the_state_word_alone() {
    let (bench, mut section) = ready_bench().await;
    let before = bench.render_section(&section, 100);
    bench.reply(&mut section, &ready_rows());

    let after = bench.render_section(&section, 100);
    assert_eq!(
        before, after,
        "the Browse detail does not change with the readiness answer"
    );
    assert!(
        words(&after).contains("code tools 2 of 3 installed \u{b7} c lists them"),
        "{after}"
    );

    // `c` lists the tools: on every row the state word (`current`, `not installed`) follows the
    // ready cell, the same one before the readiness answers and after.
    let (bench, mut section) = ready_bench().await;
    bench.key(&mut section, "c");
    let waiting = words(&tools_frame(&bench, &section));
    bench.reply(&mut section, &ready_rows());
    let answered = words(&tools_frame(&bench, &section));
    for (row, cell) in [
        ("gortex 0.64.11 0.64.11", "ready"),
        ("graphify 0.9.63 0.9.63", "not running"),
    ] {
        assert!(
            waiting.contains(&format!("{row} reading\u{2026} current")),
            "{row}: {waiting}"
        );
        assert!(
            answered.contains(&format!("{row} {cell} current")),
            "{row}: {answered}"
        );
    }
    for frame in [&waiting, &answered] {
        assert!(
            frame.contains("faketool \u{2014} 1.2.0 - not installed"),
            "{frame}"
        );
    }
}

/// T5: a state that is not `ready` puts its detail under the list when the cursor is on that row,
/// and only then.
#[tokio::test]
async fn a_row_that_is_not_ready_says_why_under_the_list_while_the_cursor_is_on_it() {
    let (bench, mut section) = ready_bench().await;
    bench.reply(&mut section, &ready_rows());
    bench.key(&mut section, "c");

    let frame = tools_frame(&bench, &section);
    assert!(
        !words(&frame).contains("daemon not reachable"),
        "the cursor is on a ready row: {frame}"
    );

    bench.key(&mut section, "j");
    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("not running: daemon not reachable: no socket"),
        "{frame}"
    );

    bench.key(&mut section, "j");
    let frame = tools_frame(&bench, &section);
    assert!(
        !words(&frame).contains("daemon not reachable"),
        "the cursor moved off it: {frame}"
    );
}

/// T5: a wrong surface says what was found and what the catalogue wants, which its state word
/// alone does not.
#[tokio::test]
async fn a_wrong_surface_row_says_found_and_want_under_the_list() {
    let (bench, mut section) = ready_bench().await;
    bench.reply(
        &mut section,
        &ready_reply(vec![ready_status(
            "gortex",
            Readiness::WrongSurface {
                found: "0.63.0".to_owned(),
                want: ">=0.64.11, <0.65.0".to_owned(),
            },
            "",
        )]),
    );
    bench.key(&mut section, "c");

    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("gortex 0.64.11 0.64.11 wrong surface current"),
        "{frame}"
    );
    assert!(
        words(&frame).contains("wrong surface: found 0.63.0, want >=0.64.11, <0.65.0"),
        "{frame}"
    );
}

/// T5: an unknown state's reason is its detail, and a warming or not installed one has nothing
/// more to say than its word.
#[tokio::test]
async fn an_unknown_row_says_its_reason_and_a_warming_one_says_nothing_more() {
    let (bench, mut section) = ready_bench().await;
    bench.reply(
        &mut section,
        &ready_reply(vec![
            ready_status(
                "gortex",
                Readiness::Unknown {
                    why: "the status read ran past 5000 ms".to_owned(),
                },
                "the status read ran past 5000 ms",
            ),
            ready_status("graphify", Readiness::Warming, ""),
        ]),
    );
    bench.key(&mut section, "c");

    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("unknown: the status read ran past 5000 ms"),
        "{frame}"
    );
    bench.key(&mut section, "j");
    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("graphify 0.9.63 0.9.63 warming"),
        "{frame}"
    );
    assert!(!words(&frame).contains("warming:"), "{frame}");
    assert!(!words(&frame).contains("ran past"), "{frame}");
}

/// T5: before the readiness answers, a row with an entry says `reading…` and a row with none says
/// `-`; the answer replaces the first.
#[tokio::test]
async fn before_the_readiness_answers_a_row_with_an_entry_reads_reading() {
    let (bench, mut section) = ready_bench().await;
    bench.key(&mut section, "c");

    let frame = tools_frame(&bench, &section);
    let words_before = words(&frame);
    for expected in [
        "gortex 0.64.11 0.64.11 reading\u{2026} current",
        "graphify 0.9.63 0.9.63 reading\u{2026} current",
        "faketool \u{2014} 1.2.0 - not installed",
    ] {
        assert!(words_before.contains(expected), "`{expected}` in {frame}");
    }

    bench.reply(&mut section, &ready_rows());
    let frame = tools_frame(&bench, &section);
    assert!(!frame.contains("reading\u{2026}"), "{frame}");
}

/// T5: a re-read in flight reads `reading…` over a row that already has an answer, until the next
/// one lands; a row with no entry still says `-`.
#[tokio::test]
async fn a_reread_in_flight_reads_reading_until_the_next_answer() {
    let (bench, mut section) = ready_bench().await;
    bench.reply(&mut section, &ready_rows());
    bench.key(&mut section, "c");
    let _ = bench.drained();

    bench.key(&mut section, "r");
    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("gortex 0.64.11 0.64.11 reading\u{2026}"),
        "{frame}"
    );
    assert!(
        words(&frame).contains("faketool \u{2014} 1.2.0 - "),
        "{frame}"
    );

    bench.reply(
        &mut section,
        &ready_reply(vec![
            ready_status("gortex", Readiness::Warming, ""),
            ready_status("graphify", Readiness::Ready, ""),
        ]),
    );
    // The versions' own re-read is still out, and says so in the state cell beside it.
    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("gortex 0.64.11 0.64.11 warming reading\u{2026}"),
        "{frame}"
    );
    assert!(
        words(&frame).contains("graphify 0.9.63 0.9.63 ready reading\u{2026}"),
        "{frame}"
    );
}

/// T5: the readiness read refused is this section's to say, like the versions': the cell reads
/// `unavailable`, the reason is under the list on that row, and the shell keeps it off the status
/// line.
#[tokio::test]
async fn a_refused_readiness_read_is_absorbed_and_shown_in_the_cell() {
    let (bench, mut section) = ready_bench().await;
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: ready_name(),
            message: "no agent runtime".to_owned(),
        },
    );
    bench.key(&mut section, "c");

    assert!(section.absorbs_failure(ready_name()));
    assert!(
        section.absorbs_failure("tool_versions"),
        "still the versions'"
    );
    assert!(!section.absorbs_failure("boxes"));
    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("gortex 0.64.11 0.64.11 unavailable current"),
        "{frame}"
    );
    assert!(
        words(&frame).contains("unavailable: no agent runtime"),
        "{frame}"
    );
    bench.key(&mut section, "j");
    bench.key(&mut section, "j");
    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("faketool \u{2014} 1.2.0 - not installed"),
        "{frame}"
    );
    assert!(
        !words(&frame).contains("unavailable: no agent runtime"),
        "a row with no entry has no readiness to refuse: {frame}"
    );
}

/// T5: a later answer replaces a refusal, and a refusal replaces an answer.
#[tokio::test]
async fn an_answer_replaces_a_refusal_and_a_refusal_an_answer() {
    let (bench, mut section) = ready_bench().await;
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: ready_name(),
            message: "no agent runtime".to_owned(),
        },
    );
    bench.reply(&mut section, &ready_rows());
    bench.key(&mut section, "c");
    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("gortex 0.64.11 0.64.11 ready"),
        "{frame}"
    );
    assert!(!frame.contains("unavailable"), "{frame}");

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: ready_name(),
            message: "the bundle readiness task panicked".to_owned(),
        },
    );
    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("gortex 0.64.11 0.64.11 unavailable"),
        "{frame}"
    );
}

/// T5: the cell is matched through the catalogue's `install`, not by name in the section: every
/// bundled entry that installs a key gives that key's row its status, and every key no entry
/// installs reads `-`.
#[tokio::test]
async fn every_bundled_install_key_gets_its_entrys_cell() {
    let catalogue = htui_core::model::bundle::bundled();
    let installs: Vec<(&String, &str)> = catalogue
        .entries
        .iter()
        .filter_map(|(key, entry)| entry.install.as_deref().map(|install| (key, install)))
        .collect();
    assert!(!installs.is_empty(), "the catalogue installs something");

    let snapshot = demo_with_tools(&[]).await;
    let (bench, mut section) = bench_with(&snapshot).await;
    let mut rows: Vec<ToolLatest> = installs
        .iter()
        .map(|(_, install)| latest(install, Ok("1.0.0")))
        .collect();
    rows.push(latest("faketool", Ok("1.0.0")));
    bench.reply(&mut section, &StoreReply::ToolVersions(rows));
    bench.reply(
        &mut section,
        &ready_reply(
            installs
                .iter()
                .map(|(key, _)| ready_status(key, Readiness::Warming, ""))
                .collect(),
        ),
    );
    bench.key(&mut section, "c");

    let frame = words(&tools_frame(&bench, &section));
    for (_, install) in &installs {
        assert!(
            frame.contains(&format!("{install} \u{2014} 1.0.0 warming not installed")),
            "`{install}` in {frame}"
        );
    }
    assert!(
        frame.contains("faketool \u{2014} 1.0.0 - not installed"),
        "{frame}"
    );
}

/// T5: a view of several rows, each state a reader can meet, as it is drawn: the ready cell is
/// the one new column, and a state that says more shows its line under the list.
#[tokio::test]
async fn the_ready_cell_in_the_tools_view_as_drawn() {
    let snapshot = demo_with_tools(&[
        ("gortex", "0.64.11"),
        ("graphify", "0.9.63"),
        ("headroom", "0.44.0"),
    ])
    .await;
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.reply(
        &mut section,
        &StoreReply::ToolVersions(vec![
            latest("gortex", Ok("0.65.0")),
            latest("graphify", Ok("0.9.63")),
            latest("headroom", Ok("0.44.0")),
            latest("serena", Ok("1.0.0")),
            latest("faketool", Ok("1.2.0")),
        ]),
    );
    bench.reply(
        &mut section,
        &ready_reply(vec![
            ready_status(
                "gortex",
                Readiness::NotRunning,
                "daemon not reachable: no socket",
            ),
            ready_status("graphify", Readiness::Ready, ""),
            ready_status(
                "headroom",
                Readiness::WrongSurface {
                    found: "0.30.0".to_owned(),
                    want: ">=0.44.0".to_owned(),
                },
                "",
            ),
            ready_status("serena", Readiness::NotInstalled, ""),
        ]),
    );
    bench.key(&mut section, "c");

    let frame = tools_frame(&bench, &section);
    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("tools_view_ready", frame);
    });
}
