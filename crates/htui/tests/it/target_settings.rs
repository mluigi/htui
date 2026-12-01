//! `Settings > Targets`, from the worker side out (MOD-44 M3, P37, P38, P40, P41, P42, P50).
//!
//! The worker half drives `htui::store_worker::serve` directly over a `Backend`, as
//! `box_settings.rs` does: one request in, one reply out, no channels and no shell. Every case
//! runs over the `MemStore` demo with this box probed with the `docker` tag, or over an offline
//! `CacheStore` for the offline cases. The one store double, [`RefusesAttach`], stands in for a
//! store that refuses `attach_child_box` after `create_target` went through (P38 step 4).
#![cfg(feature = "testkit")]

use chrono::{DateTime, Duration, Utc};
use htui::store_worker::{StoreReply, StoreRequest, serve};
use htui::target_settings::{
    self, REQUEST_NAMES, TargetAgent, TargetRow, TargetWrites, TargetsSnapshot, add_docker_target,
    image_refused, target_elsewhere, why,
};
use htui_agent::probe::ProbeStatus;
use htui_agent::ssh::{ssh_host_refused, ssh_port_refused, ssh_user_refused};
use htui_core::fixtures::{demo_data, ids};
use htui_core::model::{
    AgentBox, AttachedBox, BoxId, BoxKind, BoxRow, NewChildBox, NewRemoteBox, NewTarget, OsFamily,
    Target, TargetId, TargetKind, TargetProbe, TargetProbeOutcome, TargetStatus,
};
use htui_core::seed::{LOCAL_TARGET_ID, LOCAL_TARGET_NAME};
use htui_core::store::traits::{target_in_use, target_name_taken, target_user_project};
use htui_core::store::{MemStore, ReadStore, StoreError, WriteStore};
use htui_store::{Backend, CacheStore, DATABASE_UNREACHABLE, PgStore, Writer};
use serde_json::json;

/// The demo's one box, `DESKTOP-HTUI`, which is this box.
const HOST: &str = "DESKTOP-HTUI";

/// The demo world with this box probed with the `docker` tag.
fn docker_box() -> MemStore {
    let mut data = demo_data();
    for row in &mut data.boxes {
        if row.id == ids::BOX {
            row.probed_tags.push("docker".to_owned());
        }
    }
    MemStore::from_demo(data)
}

/// An offline backend over an empty mirror.
async fn offline(root: &tempfile::TempDir) -> Backend {
    let cache = CacheStore::open(root.path(), "targets-offline", PgStore::schema_version())
        .await
        .expect("a fresh mirror");
    Backend::Offline {
        cache,
        since: Some(Utc::now()),
    }
}

/// An `AddDockerTarget` request.
fn add(name: &str, image: &str) -> StoreRequest {
    StoreRequest::AddDockerTarget {
        name: name.to_owned(),
        image: image.to_owned(),
    }
}

/// The snapshot a `Targets` reply carries, or a panic naming what came back instead.
#[track_caller]
fn targets(reply: StoreReply) -> TargetsSnapshot {
    match reply {
        StoreReply::Targets(snapshot) => *snapshot,
        other => panic!("expected targets: {other:?}"),
    }
}

/// The snapshot a `TargetsStale` reply carries, or a panic naming what came back instead.
#[track_caller]
fn stale(reply: StoreReply) -> TargetsSnapshot {
    match reply {
        StoreReply::TargetsStale(snapshot) => *snapshot,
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

/// The listed row named `name`, or a panic listing the names.
#[track_caller]
fn row<'a>(snapshot: &'a TargetsSnapshot, name: &str) -> &'a TargetRow {
    snapshot
        .rows
        .iter()
        .find(|row| row.target.name == name)
        .unwrap_or_else(|| {
            let names: Vec<_> = snapshot.rows.iter().map(|row| &row.target.name).collect();
            panic!("no row {name:?} among {names:?}")
        })
}

/// Every target and box the store holds, to show a refusal wrote nothing.
async fn world(store: &MemStore) -> (Vec<Target>, usize) {
    let targets = store.targets().await.expect("the targets");
    let boxes = WriteStore::boxes(store).await.expect("the boxes").len();
    (targets, boxes)
}

/// Adds `dev` on `img:1` and answers the snapshot and the new row's id.
async fn added_dev(backend: &Backend) -> (TargetsSnapshot, TargetId) {
    let snapshot = targets(serve(backend, &add("dev", "img:1")).await);
    let id = snapshot.added.expect("the new row is selected");
    (snapshot, id)
}

/// P37: the read lists every non-retired target, the local one read only, and names this box.
#[tokio::test]
async fn the_read_lists_the_local_target_read_only_and_no_retired_row() {
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let gone = store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "gone".to_owned(),
            kind: TargetKind::Docker,
            locator: json!({ "image": "img:0" }),
        })
        .await
        .expect("a docker target");
    store
        .retire_target(gone.id, gone.updated_at)
        .await
        .expect("retired");

    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    assert_eq!(snapshot.here, Some(ids::BOX));
    assert_eq!(snapshot.host.as_ref().map(|host| host.id), Some(ids::BOX));
    assert!(!snapshot.offline);
    assert_eq!(snapshot.added, None);
    let names: Vec<_> = snapshot.rows.iter().map(|row| &row.target.name).collect();
    assert_eq!(names, [LOCAL_TARGET_NAME]);
    let local = &snapshot.rows[0];
    assert_eq!(local.target.id, LOCAL_TARGET_ID);
    assert_eq!(local.status, TargetStatus::Ready);
    assert!(local.read_only(snapshot.here));
    assert_eq!(local.elsewhere(snapshot.here), None);
}

/// P38: one target, docker, `{"image": "img:1"}`, with a container box of this box named `dev`,
/// selected, and never probed.
#[tokio::test]
async fn add_creates_a_docker_target_bound_to_a_container_of_this_box() {
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let (_, boxes_before) = world(&store).await;

    let (snapshot, id) = added_dev(&backend).await;
    let dev = row(&snapshot, "dev");
    assert_eq!(dev.target.id, id);
    assert_eq!(dev.target.kind, TargetKind::Docker);
    assert_eq!(dev.target.locator, json!({ "image": "img:1" }));
    let child = dev.bound.as_ref().expect("a container box");
    assert_eq!(dev.target.box_id, Some(child.id));
    assert_eq!(child.hostname, "dev");
    assert_eq!(child.kind, BoxKind::Container);
    assert_eq!(child.parent_box_id, Some(ids::BOX));
    assert_eq!(dev.status, TargetStatus::Unprepared);
    assert_eq!(dev.why, "never probed");
    assert_eq!(
        why(
            &dev.target,
            dev.bound.as_ref(),
            snapshot.host.as_ref(),
            Some("p"),
            Utc::now()
        ),
        "never probed \u{b7} p probes it"
    );
    assert!(!dev.read_only(snapshot.here));
    // MOD-131 M4 P60: every enabled agent is listed, and none has a status before a probe.
    assert!(dev.agents.iter().all(|agent| agent.status.is_none()));
    assert!(dev.login.is_empty());

    let docker: Vec<_> = store
        .targets()
        .await
        .expect("the targets")
        .into_iter()
        .filter(|target| target.kind == TargetKind::Docker)
        .collect();
    assert_eq!(docker.len(), 1, "one docker target: {docker:?}");
    let (_, boxes_after) = world(&store).await;
    assert_eq!(boxes_after, boxes_before + 1, "one container box");
}

/// P38 step 1: the image is stored trimmed.
#[tokio::test]
async fn add_trims_the_image() {
    let backend = Backend::memory(docker_box());
    let snapshot = targets(serve(&backend, &add("dev", "  img:1\t")).await);
    assert_eq!(
        row(&snapshot, "dev").target.locator,
        json!({ "image": "img:1" })
    );
}

/// P38 step 3: a name equal to this box's hostname gives the child `<name> (container)`.
#[tokio::test]
async fn add_with_this_boxs_hostname_names_the_child_a_container() {
    let backend = Backend::memory(docker_box());
    let snapshot = targets(serve(&backend, &add(HOST, "img:1")).await);
    let child = row(&snapshot, HOST)
        .bound
        .as_ref()
        .expect("a container box");
    assert_eq!(child.hostname, format!("{HOST} (container)"));
}

/// P38 step 1: an empty or spaced image, a refused or taken name, and offline write nothing.
#[tokio::test]
async fn refused_adds_write_nothing() {
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let before = world(&store).await;

    for image in ["", "   ", "img 1", "img:\u{7}1", &"a".repeat(513)] {
        let (request, message) = refusal(serve(&backend, &add("dev", image)).await);
        assert_eq!(request, "add_docker_target");
        assert!(
            message.contains(&image_refused("dev")),
            "{image:?}: {message}"
        );
    }
    let (_, message) = refusal(serve(&backend, &add(LOCAL_TARGET_NAME, "img:1")).await);
    assert!(
        message.contains(&target_name_taken(LOCAL_TARGET_NAME)),
        "{message}"
    );
    let (_, message) = refusal(serve(&backend, &add(" dev", "img:1")).await);
    assert!(message.contains("dev"), "{message}");
    assert_eq!(world(&store).await, before, "nothing was written");

    // 512 bytes is still an image.
    targets(serve(&backend, &add("long", &"a".repeat(512))).await);

    let root = tempfile::tempdir().expect("a throwaway config root");
    let backend = offline(&root).await;
    let (request, message) = refusal(serve(&backend, &add("dev", "img:1")).await);
    assert_eq!(request, "add_docker_target");
    assert!(message.contains(DATABASE_UNREACHABLE), "{message}");
}

/// A store that creates and deletes targets, and refuses every attach.
struct RefusesAttach(Writer);

/// What [`RefusesAttach`] answers an attach.
const ATTACH_REFUSED: &str = "the attach was refused";

impl TargetWrites for RefusesAttach {
    async fn create_target(&self, new: NewTarget) -> Result<Target, StoreError> {
        WriteStore::create_target(&self.0, new).await
    }

    async fn attach_child_box(&self, _new: NewChildBox) -> Result<AttachedBox, StoreError> {
        Err(StoreError::Constraint(ATTACH_REFUSED.to_owned()))
    }

    async fn delete_target(&self, id: TargetId) -> Result<(), StoreError> {
        WriteStore::delete_target(&self.0, id).await
    }
}

/// P38 step 4: an attach refused after the create deletes the target, and answers the attach.
#[tokio::test]
async fn an_attach_refused_after_the_create_deletes_the_target() {
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let host = WriteStore::boxes(&store)
        .await
        .expect("the boxes")
        .into_iter()
        .find(|record| record.row.id == ids::BOX)
        .expect("this box")
        .row;
    let double = RefusesAttach(backend.writer().expect("a memory writer"));

    let err = add_docker_target(&double, &host, "dev", "img:1")
        .await
        .expect_err("the attach is refused");
    assert!(err.to_string().contains(ATTACH_REFUSED), "{err}");
    assert!(
        store
            .targets()
            .await
            .expect("the targets")
            .iter()
            .all(|target| target.name != "dev"),
        "the target was deleted, not retired"
    );
    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    assert!(snapshot.rows.iter().all(|row| row.target.name != "dev"));
}

/// A docker target bound to a container of `host`, probed at `probed_at`.
fn docker_target(bound: Option<&BoxRow>, probed_at: Option<DateTime<Utc>>) -> Target {
    let at = DateTime::from_timestamp(1_790_000_000, 0).expect("a valid timestamp");
    Target {
        id: TargetId::new(),
        name: "dev".to_owned(),
        kind: TargetKind::Docker,
        locator: json!({ "image": "img:1" }),
        box_id: bound.map(|row| row.id),
        probed_at,
        probed_by: None,
        probe_error: None,
        image_digest: None,
        retired_at: None,
        created_at: at,
        updated_at: at,
    }
}

/// The demo box, with `tags` as its probed tags.
fn host_with(tags: &[&str]) -> BoxRow {
    let mut host = demo_data()
        .boxes
        .into_iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box");
    host.probed_tags = tags.iter().map(|tag| (*tag).to_owned()).collect();
    host.declared_tags = Vec::new();
    host
}

/// A container of `host`.
fn child_of(host: &BoxRow) -> BoxRow {
    let mut child = host.clone();
    child.id = BoxId::new();
    child.hostname = "dev".to_owned();
    child.kind = BoxKind::Container;
    child.parent_box_id = Some(host.id);
    child.probed_tags = Vec::new();
    child
}

/// P42: every branch of the why, first match first.
#[test]
fn why_covers_each_branch() {
    let now = DateTime::from_timestamp(1_790_000_000, 0).expect("a valid timestamp");
    let host = host_with(&["docker"]);
    let bare = host_with(&["rust"]);
    let child = child_of(&host);

    // MOD-47 M3 D6: an enrolled target runs on every OS, so it is never `planned`; the TUI
    // cannot probe it, so its why names no probe key, and the worker's last beat is the age.
    let worker = {
        let mut worker = child_of(&host);
        worker.hostname = "builder".to_owned();
        worker.last_seen_at = now - Duration::minutes(2);
        worker
    };
    let mut enrolled = docker_target(None, None);
    enrolled.kind = TargetKind::Enrolled;
    assert_eq!(
        why(&enrolled, None, None, Some("p"), now),
        "waiting for its worker's first probe",
        "no worker box yet"
    );
    enrolled.box_id = Some(worker.id);
    assert_eq!(
        why(&enrolled, Some(&worker), None, Some("p"), now),
        "waiting for its worker's first probe",
        "bound, never probed"
    );
    enrolled.probed_at = Some(now - Duration::minutes(5));
    assert_eq!(
        why(&enrolled, Some(&worker), None, Some("p"), now),
        "ready \u{b7} probed 5m \u{b7} worker seen 2m"
    );
    enrolled.probe_error = Some("worker credential revoked".to_owned());
    assert_eq!(
        why(&enrolled, Some(&worker), None, Some("p"), now),
        "worker credential revoked",
        "a revoked worker keeps its probe error"
    );

    let unbound = docker_target(None, None);
    assert_eq!(
        why(&unbound, None, None, Some("p"), now),
        "no container box yet \u{b7} p probes it"
    );
    assert_eq!(why(&unbound, None, None, None, now), "no container box yet");

    // MOD-131 M2 P30: an unbound ssh target has no box yet; its probe binds the remote machine.
    let mut unbound_ssh = docker_target(None, None);
    unbound_ssh.kind = TargetKind::Ssh;
    assert_eq!(
        why(&unbound_ssh, None, None, Some("p"), now),
        "no box yet \u{b7} p probes it"
    );
    assert_eq!(why(&unbound_ssh, None, None, None, now), "no box yet");

    let never = docker_target(Some(&child), None);
    assert_eq!(
        why(&never, Some(&child), Some(&host), Some("P"), now),
        "never probed \u{b7} P probes it"
    );
    assert_eq!(
        why(&never, Some(&child), Some(&host), None, now),
        "never probed"
    );

    let mut failed = docker_target(Some(&child), Some(now));
    failed.probe_error = Some("pull access denied for img\nsecond line".to_owned());
    assert_eq!(
        why(&failed, Some(&child), Some(&host), Some("p"), now),
        "pull access denied for img"
    );

    let probed = docker_target(Some(&child), Some(now - Duration::minutes(5)));
    assert_eq!(
        why(&probed, Some(&child), Some(&bare), Some("p"), now),
        "this box has no docker tag \u{b7} probe it in Settings \u{203a} Boxes"
    );
    assert_eq!(
        why(&probed, Some(&child), Some(&host), Some("p"), now),
        "ready \u{b7} probed 5m"
    );

    let local = htui_core::seed::local_target(now);
    assert_eq!(why(&local, None, None, Some("p"), now), "ready");
}

/// P42 through the read: a failed probe reads as its error's first line.
#[tokio::test]
async fn the_read_gives_a_failed_probes_first_line() {
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let (_, id) = added_dev(&backend).await;
    store
        .record_target_probe(&TargetProbe {
            target: id,
            at: Utc::now(),
            by: ids::BOX,
            outcome: TargetProbeOutcome::Failed {
                error: "docker: command not found\nexit 127".to_owned(),
            },
        })
        .await
        .expect("a failed probe");
    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    let dev = row(&snapshot, "dev");
    assert_eq!(dev.status, TargetStatus::Unreachable);
    assert_eq!(dev.why, "docker: command not found");
}

/// P40: an `unauthenticated` child row gives one login hint, the command a person types.
#[tokio::test]
async fn an_unauthenticated_child_row_gives_one_login_hint() {
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let (snapshot, _) = added_dev(&backend).await;
    let child = row(&snapshot, "dev")
        .bound
        .clone()
        .expect("a container box");
    let agent = demo_data().agents[0].clone();
    let at = Utc::now();
    store
        .upsert_agent_box(&AgentBox {
            agent_id: agent.id,
            box_id: child.id,
            enabled: false,
            version: None,
            path: None,
            probed_at: Some(at),
            quota: None,
            quota_at: None,
            updated_at: at,
            probe: Some(json!({ "status": "unauthenticated" })),
        })
        .await
        .expect("a child row");

    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    let dev = row(&snapshot, "dev");
    assert_eq!(
        probed(dev),
        [(agent.name.clone(), ProbeStatus::Unauthenticated)]
    );
    assert_eq!(dev.login.len(), 1, "{:?}", dev.login);
    assert_eq!(dev.login[0].agent, agent.id);
    assert_eq!(dev.login[0].agent_name, agent.name);
    assert!(
        dev.login[0].command.starts_with("docker run --rm -it"),
        "{}",
        dev.login[0].command
    );
}

/// The `(name, status)` of each of `row`'s agents a probe wrote a status for, by name.
fn probed(row: &TargetRow) -> Vec<(String, ProbeStatus)> {
    row.agents
        .iter()
        .filter_map(|agent| agent.status.map(|status| (agent.name.clone(), status)))
        .collect()
}

/// MOD-131 M4 P60: a row lists every **enabled** agent row, by name, not only those the probe
/// wrote: each with the bound box's status when its probe wrote one, and whether the row declares
/// an in-app source (`launch::declares_install`). A disabled row is not listed.
#[tokio::test]
async fn the_read_lists_every_enabled_agent_with_its_status_and_source() {
    let mut data = demo_data();
    for row in &mut data.boxes {
        if row.id == ids::BOX {
            row.probed_tags.push("docker".to_owned());
        }
    }
    assert!(data.agents.len() > 2, "the demo seeds several agents");
    let disabled = data.agents.last_mut().expect("an agent");
    disabled.enabled = false;
    let disabled = disabled.id;
    let store = MemStore::from_demo(data.clone());
    let backend = Backend::memory(store.clone());
    let (snapshot, _) = added_dev(&backend).await;
    let child = row(&snapshot, "dev")
        .bound
        .clone()
        .expect("a container box");
    let probed_agent = data.agents[0].clone();
    let at = Utc::now();
    store
        .upsert_agent_box(&AgentBox {
            agent_id: probed_agent.id,
            box_id: child.id,
            enabled: false,
            version: None,
            path: None,
            probed_at: Some(at),
            quota: None,
            quota_at: None,
            updated_at: at,
            probe: Some(json!({ "status": "unauthenticated" })),
        })
        .await
        .expect("a child row");

    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    let dev = row(&snapshot, "dev");
    let mut expected: Vec<TargetAgent> = data
        .agents
        .iter()
        .filter(|agent| agent.enabled)
        .map(|agent| TargetAgent {
            id: agent.id,
            name: agent.name.clone(),
            status: (agent.id == probed_agent.id).then_some(ProbeStatus::Unauthenticated),
            installable: htui_agent::launch::declares_install(&agent.launch),
        })
        .collect();
    expected.sort_by(|a, b| a.name.cmp(&b.name));
    assert_eq!(dev.agents, expected);
    assert!(dev.agents.iter().all(|agent| agent.id != disabled));
    // The seeds hold both kinds, so the column is read rather than assumed.
    assert!(
        dev.agents.iter().any(|agent| agent.installable),
        "{expected:?}"
    );
    assert!(
        dev.agents.iter().any(|agent| !agent.installable),
        "{expected:?}"
    );
    // The local target is no target to install on: it lists none.
    assert!(row(&snapshot, LOCAL_TARGET_NAME).agents.is_empty());
}

/// P41: `Applied` drops the row.
#[tokio::test]
async fn retire_drops_the_row() {
    let backend = Backend::memory(docker_box());
    let (snapshot, id) = added_dev(&backend).await;
    let expected = row(&snapshot, "dev").target.updated_at;
    let snapshot = targets(serve(&backend, &StoreRequest::RetireTarget { id, expected }).await);
    assert!(snapshot.rows.iter().all(|row| row.target.id != id));
    assert_eq!(snapshot.added, None);
}

/// P41: a spent token answers `TargetsStale` with the row as it is now, and writes nothing.
#[tokio::test]
async fn retire_with_a_spent_token_is_stale() {
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let (snapshot, id) = added_dev(&backend).await;
    let expected = row(&snapshot, "dev").target.updated_at - Duration::seconds(1);
    let snapshot = stale(serve(&backend, &StoreRequest::RetireTarget { id, expected }).await);
    assert!(row(&snapshot, "dev").target.retired_at.is_none());
    assert!(
        store
            .target(id)
            .await
            .expect("the target")
            .retired_at
            .is_none()
    );
}

/// P41: a target a workspace names answers `Failed` with `target_in_use`'s sentence.
#[tokio::test]
async fn retire_of_a_target_in_use_is_refused_and_writes_nothing() {
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let (snapshot, id) = added_dev(&backend).await;
    let expected = row(&snapshot, "dev").target.updated_at;
    let choices = match serve(
        &backend,
        &StoreRequest::TargetChoices(ids::WORKSPACE_PLATFORM),
    )
    .await
    {
        StoreReply::TargetChoices { choices, .. } => choices,
        other => panic!("expected the choices: {other:?}"),
    };
    let (scope, token) = choices.scope_row.expect("the workspace's scope row");
    let slug = demo_data()
        .projects
        .into_iter()
        .find(|project| project.id == scope)
        .expect("the scope row")
        .slug;
    match serve(
        &backend,
        &StoreRequest::SetWorkspaceTarget {
            workspace: ids::WORKSPACE_PLATFORM,
            expected: token,
            target: Some(id),
        },
    )
    .await
    {
        StoreReply::WorkspaceTargetSet { .. } => {}
        other => panic!("expected the target set: {other:?}"),
    }

    let (request, message) =
        refusal(serve(&backend, &StoreRequest::RetireTarget { id, expected }).await);
    assert_eq!(request, "retire_target");
    assert!(
        message.contains(&target_in_use("dev", &[target_user_project(&slug)])),
        "{message}"
    );
    assert!(
        store
            .target(id)
            .await
            .expect("the target")
            .retired_at
            .is_none()
    );
}

/// P37: a docker target whose host is another machine is read only, and its retire is refused
/// with `target_elsewhere` before the store is asked.
#[tokio::test]
async fn a_target_of_another_box_is_read_only_and_not_retired_here() {
    let mut data = demo_data();
    let mut other = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    other.id = BoxId::new();
    other.hostname = "OTHER-BOX".to_owned();
    let other_id = other.id;
    data.boxes.push(other);
    let store = MemStore::from_demo(data);
    let backend = Backend::memory(store.clone());
    let target = store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "theirs".to_owned(),
            kind: TargetKind::Docker,
            locator: json!({ "image": "img:1" }),
        })
        .await
        .expect("a docker target");
    store
        .attach_child_box(NewChildBox {
            id: BoxId::new(),
            parent: other_id,
            hostname: "theirs".to_owned(),
            target: target.id,
        })
        .await
        .expect("attached to the other box");

    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    let theirs = row(&snapshot, "theirs");
    assert_eq!(theirs.elsewhere(snapshot.here), Some("OTHER-BOX"));
    assert!(theirs.read_only(snapshot.here));
    let expected = theirs.target.updated_at;

    let (request, message) = refusal(
        serve(
            &backend,
            &StoreRequest::RetireTarget {
                id: target.id,
                expected,
            },
        )
        .await,
    );
    assert_eq!(request, "retire_target");
    assert!(
        message.contains(&target_elsewhere("theirs", "OTHER-BOX")),
        "{message}"
    );
    assert!(
        store
            .target(target.id)
            .await
            .expect("the target")
            .retired_at
            .is_none()
    );
}

/// P37: offline the read answers from the mirror, marked offline; the retire is refused.
#[tokio::test]
async fn offline_the_read_is_from_the_mirror_and_writes_are_refused() {
    let root = tempfile::tempdir().expect("a throwaway config root");
    let backend = offline(&root).await;
    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    assert!(snapshot.offline);
    assert_eq!(snapshot.host, None);
    assert!(snapshot.rows.iter().all(|row| row.bound.is_none()));

    let (request, message) = refusal(
        serve(
            &backend,
            &StoreRequest::RetireTarget {
                id: TargetId::new(),
                expected: Utc::now(),
            },
        )
        .await,
    );
    assert_eq!(request, "retire_target");
    assert!(message.contains(DATABASE_UNREACHABLE), "{message}");
}

/// An `AddSshTarget` request.
fn add_ssh(name: &str, host: &str, user: Option<&str>, port: Option<u16>) -> StoreRequest {
    StoreRequest::AddSshTarget {
        name: name.to_owned(),
        host: host.to_owned(),
        user: user.map(str::to_owned),
        port,
    }
}

/// The demo world with a second machine box, `OTHER-BOX`, and its id.
fn with_other_box() -> (MemStore, BoxId) {
    let mut data = demo_data();
    let mut other = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    other.id = BoxId::new();
    other.hostname = "OTHER-BOX".to_owned();
    let other_id = other.id;
    data.boxes.push(other);
    (MemStore::from_demo(data), other_id)
}

/// MOD-131 P12: an ssh add stores the locator as given (absent keys for what was left out),
/// binds no box (the first probe does), and reads `unprepared` until then (M2 P30).
#[tokio::test]
async fn an_ssh_add_stores_the_locator_unbound_and_unprepared() {
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let (_, boxes_before) = world(&store).await;

    let snapshot = targets(
        serve(
            &backend,
            &add_ssh("devbox", " dev.example ", Some("ci"), Some(2222)),
        )
        .await,
    );
    let id = snapshot.added.expect("the new row is selected");
    let devbox = row(&snapshot, "devbox");
    assert_eq!(devbox.target.id, id);
    assert_eq!(devbox.target.kind, TargetKind::Ssh);
    assert_eq!(
        devbox.target.locator,
        json!({ "host": "dev.example", "user": "ci", "port": 2222 })
    );
    assert_eq!(devbox.target.box_id, None);
    assert_eq!(devbox.bound, None);
    assert_eq!(devbox.status, TargetStatus::Unprepared);
    assert_eq!(devbox.why, "no box yet");
    assert!(!devbox.read_only(snapshot.here));
    assert_eq!(world(&store).await.1, boxes_before, "no box is made");

    let snapshot =
        targets(serve(&backend, &add_ssh("bare", "bare.example", Some(" "), None)).await);
    assert_eq!(
        row(&snapshot, "bare").target.locator,
        json!({ "host": "bare.example" }),
        "a blank user is no user"
    );
}

/// MOD-131 P12: a bad host, user or port, a refused name, and offline write nothing.
#[tokio::test]
async fn refused_ssh_adds_write_nothing() {
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let before = world(&store).await;

    for (host, user, port, sentence) in [
        ("", None, None, ssh_host_refused("")),
        (
            "-oProxyCommand=x",
            None,
            None,
            ssh_host_refused("-oProxyCommand=x"),
        ),
        ("a b", None, None, ssh_host_refused("a b")),
        ("dev", Some("a@b"), None, ssh_user_refused("a@b")),
        ("dev", Some("-l"), None, ssh_user_refused("-l")),
        ("dev", None, Some(0), ssh_port_refused("0")),
    ] {
        let (request, message) =
            refusal(serve(&backend, &add_ssh("devbox", host, user, port)).await);
        assert_eq!(request, "add_ssh_target");
        assert!(
            message.contains(&sentence),
            "{host:?} {user:?} {port:?}: {message}"
        );
    }
    let (_, message) =
        refusal(serve(&backend, &add_ssh(LOCAL_TARGET_NAME, "dev", None, None)).await);
    assert!(
        message.contains(&target_name_taken(LOCAL_TARGET_NAME)),
        "{message}"
    );
    assert_eq!(world(&store).await, before, "nothing was written");

    let root = tempfile::tempdir().expect("a throwaway config root");
    let backend = offline(&root).await;
    let (request, message) = refusal(serve(&backend, &add_ssh("devbox", "dev", None, None)).await);
    assert_eq!(request, "add_ssh_target");
    assert!(message.contains(DATABASE_UNREACHABLE), "{message}");
}

/// MOD-131 D1: an ssh target bound to a remote box another box made is not that box's to
/// manage: it is writable here, and its retire applies.
#[tokio::test]
async fn an_ssh_target_bound_by_another_box_is_managed_here() {
    let (store, other) = with_other_box();
    let backend = Backend::memory(store.clone());
    let target = store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "devbox".to_owned(),
            kind: TargetKind::Ssh,
            locator: json!({ "host": "dev.example" }),
        })
        .await
        .expect("an ssh target");
    store
        .bind_remote_box(NewRemoteBox {
            id: BoxId::new(),
            owner: other,
            hostname: "dev-remote".to_owned(),
            os_family: OsFamily::Linux,
            target: target.id,
        })
        .await
        .expect("bound by the other box");

    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    let devbox = row(&snapshot, "devbox");
    assert_eq!(
        devbox.bound.as_ref().map(|bound| bound.hostname.as_str()),
        Some("dev-remote")
    );
    assert_eq!(devbox.elsewhere(snapshot.here), None);
    assert!(!devbox.read_only(snapshot.here));

    let snapshot = targets(
        serve(
            &backend,
            &StoreRequest::RetireTarget {
                id: target.id,
                expected: devbox.target.updated_at,
            },
        )
        .await,
    );
    assert!(snapshot.rows.iter().all(|row| row.target.name != "devbox"));
}

/// An `AddSshDockerTarget` request.
fn add_ssh_docker(
    name: &str,
    host: &str,
    user: Option<&str>,
    port: Option<u16>,
    image: &str,
) -> StoreRequest {
    StoreRequest::AddSshDockerTarget {
        name: name.to_owned(),
        host: host.to_owned(),
        user: user.map(str::to_owned),
        port,
        image: image.to_owned(),
    }
}

/// MOD-131 M3 P46: an ssh_docker add stores `{host, user, port, image}` trimmed (absent keys for
/// what was left out), binds no box (the first probe binds the machine and its container), and
/// reads `unprepared`, `no box yet`, until then.
#[tokio::test]
async fn an_ssh_docker_add_stores_the_locator_unbound_and_unprepared() {
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let (_, boxes_before) = world(&store).await;

    let snapshot = targets(
        serve(
            &backend,
            &add_ssh_docker(
                "remote-dev",
                " dev.example ",
                Some("ci"),
                Some(2222),
                " example/dev:1 ",
            ),
        )
        .await,
    );
    let id = snapshot.added.expect("the new row is selected");
    let remote = row(&snapshot, "remote-dev");
    assert_eq!(remote.target.id, id);
    assert_eq!(remote.target.kind, TargetKind::SshDocker);
    assert_eq!(
        remote.target.locator,
        json!({ "host": "dev.example", "user": "ci", "port": 2222, "image": "example/dev:1" })
    );
    assert_eq!(remote.target.box_id, None);
    assert_eq!(remote.bound, None);
    assert_eq!(remote.status, TargetStatus::Unprepared);
    assert_eq!(remote.why, "no box yet");
    assert!(remote.login.is_empty());
    assert!(!remote.read_only(snapshot.here));
    assert_eq!(world(&store).await.1, boxes_before, "no box is made");

    let snapshot = targets(
        serve(
            &backend,
            &add_ssh_docker("bare", "bare.example", Some(" "), None, "img:1"),
        )
        .await,
    );
    assert_eq!(
        row(&snapshot, "bare").target.locator,
        json!({ "host": "bare.example", "image": "img:1" }),
        "a blank user is no user"
    );
}

/// MOD-131 M3 P46: a bad host, user, port or image, a refused name, and offline write nothing;
/// each is the worker's sentence, in that order.
#[tokio::test]
async fn refused_ssh_docker_adds_write_nothing() {
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let before = world(&store).await;

    for (host, user, port, image, sentence) in [
        ("", None, None, "img:1", ssh_host_refused("")),
        ("a b", None, None, "", ssh_host_refused("a b")),
        ("dev", Some("a@b"), None, "img:1", ssh_user_refused("a@b")),
        ("dev", None, Some(0), "img:1", ssh_port_refused("0")),
        ("dev", None, None, "", image_refused("remote-dev")),
        ("dev", None, None, " ", image_refused("remote-dev")),
        ("dev", None, None, "-v", image_refused("remote-dev")),
        ("dev", None, None, "a b", image_refused("remote-dev")),
    ] {
        let (request, message) = refusal(
            serve(
                &backend,
                &add_ssh_docker("remote-dev", host, user, port, image),
            )
            .await,
        );
        assert_eq!(request, "add_ssh_docker_target");
        assert!(
            message.contains(&sentence),
            "{host:?} {user:?} {port:?} {image:?}: {message}"
        );
    }
    let (_, message) = refusal(
        serve(
            &backend,
            &add_ssh_docker(" remote-dev", "dev", None, None, "img:1"),
        )
        .await,
    );
    let name = htui_core::model::target_name_refusal(" remote-dev").expect("a refused name");
    assert!(message.contains(&name), "{message}");
    let (_, message) = refusal(
        serve(
            &backend,
            &add_ssh_docker(LOCAL_TARGET_NAME, "dev", None, None, "img:1"),
        )
        .await,
    );
    assert!(
        message.contains(&target_name_taken(LOCAL_TARGET_NAME)),
        "{message}"
    );
    assert_eq!(world(&store).await, before, "nothing was written");

    let root = tempfile::tempdir().expect("a throwaway config root");
    let backend = offline(&root).await;
    let (request, message) = refusal(
        serve(
            &backend,
            &add_ssh_docker("remote-dev", "dev", None, None, "img:1"),
        )
        .await,
    );
    assert_eq!(request, "add_ssh_docker_target");
    assert!(message.contains(DATABASE_UNREACHABLE), "{message}");
}

/// MOD-131 M3 P46: the why of an ssh_docker target: `no box yet` unbound, and a machine probed
/// without the `docker` tag names the remote machine, not this box.
#[test]
fn why_covers_an_ssh_docker_target() {
    let mut target = docker_target(None, None);
    target.kind = TargetKind::SshDocker;
    let now = Utc::now();
    assert_eq!(
        why(&target, None, None, Some("p"), now),
        "no box yet \u{b7} p probes it"
    );
    let machine = host_with(&[]);
    let container = child_of(&machine);
    target.box_id = Some(container.id);
    target.probed_at = Some(now);
    assert_eq!(
        why(&target, Some(&container), Some(&machine), Some("p"), now),
        format!(
            "{} \u{b7} p probes it",
            target_settings::REMOTE_NO_DOCKER_TAG
        )
    );
    assert_eq!(
        target_settings::REMOTE_NO_DOCKER_TAG,
        "the remote machine has no docker tag"
    );
    let machine = host_with(&["docker"]);
    assert_eq!(
        why(&target, Some(&container), Some(&machine), Some("p"), now),
        "ready \u{b7} probed 0s"
    );
}

/// The five requests are named as `REQUEST_NAMES` lists them, the read first.
#[test]
fn the_requests_are_named_as_listed() {
    assert_eq!(
        [
            StoreRequest::Targets.name(),
            add("dev", "img:1").name(),
            StoreRequest::RetireTarget {
                id: TargetId::new(),
                expected: Utc::now(),
            }
            .name(),
            add_ssh("devbox", "dev", None, None).name(),
            add_ssh_docker("remote-dev", "dev", None, None, "img:1").name(),
        ],
        REQUEST_NAMES
    );
    assert_eq!(target_settings::READ_NAME, REQUEST_NAMES[0]);
}

/// An enrolled worker named `hostname`, redeemed through `ServerStore` as this box's user: a
/// machine box with its own bound `enrolled` target (only a redeem binds one).
async fn enrol(store: &MemStore, hostname: &str) -> htui_core::model::EnrolledWorker {
    use htui_core::model::{EnrolWorkerRequest, EnrolmentTokenId, NewEnrolmentToken};
    use htui_core::store::ServerStore;
    let token_hash = "11".repeat(32);
    store
        .create_enrolment_token(NewEnrolmentToken {
            id: EnrolmentTokenId::new(),
            token_hash: token_hash.clone(),
            label: hostname.to_owned(),
            expires_at: Utc::now() + Duration::hours(1),
            created_by: host_with(&[]).user_id,
        })
        .await
        .expect("a token");
    store
        .redeem_enrolment_token(EnrolWorkerRequest {
            token_hash,
            worker_key_hash: "22".repeat(32),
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
        .expect("the worker enrols")
}

/// What an enrolled worker's own probe reports (D5): tags, one agent row.
fn worker_report(box_id: BoxId) -> htui_core::model::EnrolledProbeReport {
    use htui_core::model::{AgentBox, BoxProbe, EnrolledProbeReport, ProbedTool};
    EnrolledProbeReport {
        probe: BoxProbe {
            box_id,
            os_version: "24.04".to_owned(),
            cpu: "test cpu".to_owned(),
            ram_mb: Some(8192),
            gpu_present: false,
            gpu_vendor: None,
            tools: vec![ProbedTool {
                name: "git".to_owned(),
                version: "2.50".to_owned(),
                path: "/usr/bin/git".to_owned(),
            }],
            probed_tags: vec!["git".to_owned(), "rust".to_owned()],
            htui_version: "0.2.1".to_owned(),
            spec_digest: "77".repeat(32),
            probed_at: Utc::now(),
        },
        agents: vec![AgentBox {
            agent_id: ids::AGENT_CLAUDE,
            box_id,
            enabled: true,
            version: Some("1.2.3".to_owned()),
            path: Some("/usr/bin/claude".to_owned()),
            probed_at: Some(Utc::now()),
            quota: None,
            quota_at: None,
            updated_at: Utc::now(),
            probe: Some(json!({ "status": "ready", "source": "probe" })),
        }],
        os_family: OsFamily::Linux,
        arch: "x86_64".to_owned(),
    }
}

/// MOD-47 M3 D5, D6: an enrolled target is listed read only (its worker is another box), reads
/// `unprepared` until its worker's first probe and `ready` after it, and then lists the agents
/// the worker reported (the read asks an enrolled box's agent rows as it does a docker box's).
#[tokio::test]
async fn an_enrolled_row_reads_waiting_then_ready_with_its_agents() {
    use htui_core::store::ServerStore;
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let worker = enrol(&store, "builder").await;

    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    let waiting = row(&snapshot, &worker.target_name);
    assert_eq!(waiting.target.kind, TargetKind::Enrolled);
    assert_eq!(waiting.status, TargetStatus::Unprepared);
    assert_eq!(waiting.why, "waiting for its worker's first probe");
    assert_eq!(waiting.elsewhere(snapshot.here), Some("builder"));
    assert!(waiting.read_only(snapshot.here));
    assert!(
        waiting.agents.iter().all(|agent| agent.status.is_none()),
        "no probe recorded a status yet: {:?}",
        waiting.agents
    );

    store
        .apply_enrolled_probe(worker.box_id, &worker_report(worker.box_id))
        .await
        .expect("the worker's probe applies");
    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    let ready = row(&snapshot, &worker.target_name);
    assert_eq!(ready.status, TargetStatus::Ready);
    assert!(
        ready.why.starts_with("ready \u{b7} probed ") && ready.why.contains(" \u{b7} worker seen "),
        "{}",
        ready.why
    );
    assert!(
        ready
            .agents
            .iter()
            .any(|agent| agent.id == ids::AGENT_CLAUDE && agent.status.is_some()),
        "{:?}",
        ready.agents
    );
    assert!(ready.read_only(snapshot.here));
}

/// MOD-47 M3 D6: the `O` box picker lists an enrolled box (executor `worker`, never `no checkout`),
/// and the target a pick on it enqueues on is its enrolled target, which any box may enqueue
/// once ready and which its own worker drives (no `executing_box_id`).
#[tokio::test]
async fn the_box_picker_picks_the_enrolled_target() {
    use htui_core::model::{Executor, RUNNABLE_KINDS, TargetBinding, driver_of, run_start_refusal};
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let worker = enrol(&store, "builder").await;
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
    let choice = choices
        .boxes
        .iter()
        .find(|choice| choice.box_id == worker.box_id)
        .unwrap_or_else(|| panic!("the enrolled box is offered: {choices:?}"));
    assert_eq!(choice.hostname, "builder");
    assert_eq!(choice.executor, Executor::Worker);
    assert!(choice.no_checkout.is_empty(), "{choice:?}");

    let target = WriteStore::box_target(&store, worker.box_id)
        .await
        .expect("the enrolled box's target");
    assert_eq!(
        (target.id, target.kind),
        (worker.target_id, TargetKind::Enrolled)
    );
    let bound = WriteStore::boxes(&store)
        .await
        .expect("the boxes")
        .into_iter()
        .map(|record| record.row)
        .find(|row| row.id == worker.box_id)
        .expect("the worker's box");
    let binding = TargetBinding {
        target,
        bound: Some(bound),
        host: None,
    };
    assert_eq!(driver_of(&binding, ids::BOX), None);
    // Unprepared until the worker's first probe: refused as not ready, not as elsewhere.
    assert!(
        run_start_refusal(&binding, ids::BOX, RUNNABLE_KINDS).is_some_and(|refusal| matches!(
            refusal,
            htui_core::model::TargetRefusal::NotReady { .. }
        ))
    );
}

/// P39: the probe of a target from the TUI, through the agent runtime over the fake docker CLI
/// (`AgentRuntime::with_docker_cli`), with this build's `htui` as the helper the probe container
/// runs, or a canned report where a case needs one. Linux only: no other build runs a docker
/// target (D3).
#[cfg(target_os = "linux")]
mod probe;

/// The section half (MOD-44 M3, P37, P41, P43, P50): a `SectionBench` for the keys and replies a
/// frame cannot show (a request that went out, the token it carried), a `Harness` for the
/// product's wiring, and named frames. The section holds no store (`R-NF-3`), so every snapshot it
/// is handed came out of `target_settings::serve`, or is one of those edited by hand to stand for
/// a state the demo cannot reach (offline, another box's target, a fixed login command).
mod section;
