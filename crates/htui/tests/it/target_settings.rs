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
    self, REQUEST_NAMES, TargetRow, TargetWrites, TargetsSnapshot, add_docker_target,
    image_refused, target_elsewhere, why,
};
use htui_agent::probe::ProbeStatus;
use htui_core::fixtures::{demo_data, ids};
use htui_core::model::{
    AgentBox, AttachedBox, BoxId, BoxKind, BoxRow, NewChildBox, NewTarget, Target, TargetId,
    TargetKind, TargetProbe, TargetProbeOutcome, TargetStatus,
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
    assert!(dev.agents.is_empty());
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

    let mut planned = docker_target(Some(&child), Some(now));
    planned.kind = TargetKind::Ssh;
    assert_eq!(
        why(&planned, Some(&child), Some(&host), Some("p"), now),
        "planned \u{b7} runs once MOD-131 lands"
    );

    let unbound = docker_target(None, None);
    assert_eq!(
        why(&unbound, None, None, Some("p"), now),
        "no container box yet \u{b7} p probes it"
    );
    assert_eq!(why(&unbound, None, None, None, now), "no container box yet");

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
        dev.agents,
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

/// The three requests are named as `REQUEST_NAMES` lists them, the read first.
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
        ],
        REQUEST_NAMES
    );
    assert_eq!(target_settings::READ_NAME, REQUEST_NAMES[0]);
}

/// P39: the probe of a target from the TUI, through the agent runtime over the fake docker CLI
/// (`AgentRuntime::with_docker_cli`), with this build's `htui` as the helper the probe container
/// runs, or a canned report where a case needs one. Linux only: no other build runs a docker
/// target (D3).
#[cfg(target_os = "linux")]
mod probe {
    use std::path::PathBuf;
    use std::time::Duration;

    use htui::agent_worker::{
        AgentRuntime, ProbedTarget, Served, TARGET_PROBE_RUNNING, TargetProbeReport,
        probe_kind_refused,
    };
    use htui::app::Action;
    use htui::store_worker::{Origin, ReplyEnvelope, RequestEnvelope};
    use htui::testkit::Harness;
    use htui_agent::box_probe::child::{CHILD_PROBE_PROTOCOL, ChildAgentOutcome, ChildProbeReport};
    use htui_agent::docker::cli::DockerCli;
    use htui_agent::docker::testkit::FakeDocker;
    use htui_agent::docker::{no_docker_cli, probe_name};
    use htui_agent::registry::DriverFactory;
    use htui_core::model::{BoxProbe, OsFamily, ProbedTool};
    use htui_store::REGISTRY_ON_SERVER_ONLY;
    use tokio::sync::mpsc;

    use super::*;

    const HTUI: &str = env!("CARGO_BIN_EXE_htui");
    const IMAGE: &str = "img:1";
    const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    /// Long enough for one probe through the real `htui` on a loaded box.
    const PROBE_LIMIT: Duration = Duration::from_secs(120);

    /// `git` on this box, which the wrapper's `PATH` exposes alone.
    fn host_git() -> PathBuf {
        let path = std::env::var_os("PATH").expect("a PATH");
        std::env::split_paths(&path)
            .map(|dir| dir.join("git"))
            .find(|candidate| candidate.is_file())
            .expect("git is installed on this box")
    }

    /// The fake docker CLI with [`IMAGE`] present, in `scratch`.
    fn fake_in(scratch: &tempfile::TempDir) -> FakeDocker {
        let fake = FakeDocker::new(scratch.path().join("docker"));
        fake.add_image(IMAGE, DIGEST);
        fake
    }

    /// The helper is this build's `htui`, run with a `PATH` holding only `git`, so the probe
    /// finds `git` and spawns none of this box's agents.
    fn real_helper(fake: &FakeDocker, scratch: &tempfile::TempDir) {
        let bin = scratch.path().join("path");
        std::fs::create_dir_all(&bin).expect("the PATH directory");
        std::os::unix::fs::symlink(host_git(), bin.join("git")).expect("link git");
        fake.helper(&format!(
            "#!/bin/sh\nPATH='{}'\nexport PATH\nexec '{HTUI}' \"$@\"\n",
            bin.display()
        ));
    }

    /// The helper answers `--version` and prints `report` for `child-probe`.
    fn canned_helper(fake: &FakeDocker, scratch: &tempfile::TempDir, report: &ChildProbeReport) {
        let out = scratch.path().join("report.out");
        std::fs::write(
            &out,
            serde_json::to_string(report).expect("the report serialises"),
        )
        .expect("write the canned report");
        fake.helper(&format!(
            "#!/bin/sh\ncase $1 in\n  --version) echo 'htui 9.9.9' ;;\n  child-probe) cat \
             >/dev/null; cat '{}' ;;\n  *) exit 2 ;;\nesac\n",
            out.display()
        ));
    }

    /// A runtime driving `program` as its docker CLI.
    fn runtime_on(program: impl Into<PathBuf>) -> AgentRuntime {
        AgentRuntime::new(DriverFactory::new()).with_docker_cli(DockerCli::at(program))
    }

    fn envelope(seq: u64, id: TargetId) -> RequestEnvelope {
        RequestEnvelope {
            seq,
            origin: Origin::App,
            request: StoreRequest::ProbeTarget(id),
        }
    }

    /// Every reply sent so far.
    fn drain(rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>) -> Vec<ReplyEnvelope> {
        let mut out = Vec::new();
        while let Ok(reply) = rx.try_recv() {
            out.push(reply);
        }
        out
    }

    /// Serves one `ProbeTarget` of `id`, awaits the task, and answers the one report it sent.
    async fn probed(
        runtime: &mut AgentRuntime,
        backend: &Backend,
        id: TargetId,
    ) -> TargetProbeReport {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let served = runtime.serve(backend, &tx, &envelope(1, id)).await;
        assert!(
            matches!(served, Served::Deferred),
            "the probe is spawned, not answered inline"
        );
        runtime.finish_background(PROBE_LIMIT).await;
        let mut replies = drain(&mut rx);
        assert_eq!(replies.len(), 1, "one reply: {replies:?}");
        let reply = replies.remove(0);
        assert_eq!(reply.seq, 1);
        match reply.reply {
            StoreReply::TargetProbed(report) => *report,
            other => panic!("expected a target probe report: {other:?}"),
        }
    }

    /// The `Failed` a request refused before anything spawned answers inline.
    async fn refused(runtime: &mut AgentRuntime, backend: &Backend, id: TargetId) -> String {
        let (tx, mut rx) = mpsc::unbounded_channel();
        match runtime.serve(backend, &tx, &envelope(1, id)).await {
            Served::Reply(reply) => {
                let (request, message) = refusal(reply);
                assert_eq!(request, "probe_target");
                assert!(!runtime.target_probe_running(), "nothing was spawned");
                assert!(drain(&mut rx).is_empty());
                message
            }
            _ => panic!("the probe is refused inline"),
        }
    }

    /// The `box` row `id`, with its tools.
    async fn box_record(store: &MemStore, id: BoxId) -> htui_core::model::BoxRecord {
        WriteStore::boxes(store)
            .await
            .expect("the boxes")
            .into_iter()
            .find(|record| record.row.id == id)
            .expect("the box is listed")
    }

    /// P39: a probe of a fresh docker target makes it ready, fills its linux child box with
    /// `git` among its tools, sets the digest, writes the child's agent rows, removes the probe
    /// container last, and replies once with `Ok`.
    #[tokio::test]
    async fn a_probe_of_a_fresh_docker_target_makes_it_ready() {
        let scratch = tempfile::tempdir().expect("scratch");
        let fake = fake_in(&scratch);
        real_helper(&fake, &scratch);
        let store = docker_box();
        let backend = Backend::memory(store.clone());
        let (snapshot, id) = added_dev(&backend).await;
        let child = row(&snapshot, "dev")
            .bound
            .clone()
            .expect("a container box");
        let mut runtime = runtime_on(fake.program());

        let report = probed(&mut runtime, &backend, id).await;
        assert_eq!(report.target, id);
        assert_eq!(report.name, "dev");
        let rows = store.agent_boxes(child.id).await.expect("the child's rows");
        assert!(!rows.is_empty(), "the probe writes the child's agent rows");
        assert_eq!(
            report.outcome,
            Ok(ProbedTarget {
                status: TargetStatus::Ready,
                agents_written: rows.len(),
            })
        );

        let target = store.target(id).await.expect("the target");
        assert_eq!(target.image_digest.as_deref(), Some(DIGEST));
        assert_eq!(target.probe_error, None);
        let record = box_record(&store, child.id).await;
        assert_eq!(record.row.os_family, Some(OsFamily::Linux));
        assert!(
            record.tools.iter().any(|tool| tool.name == "git"),
            "{:?}",
            record.tools
        );
        assert_eq!(
            fake.calls().last().cloned(),
            Some(vec!["rm".to_owned(), "-f".to_owned(), probe_name(id)])
        );
        assert_eq!(fake.status(&probe_name(id)), None);

        let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
        assert_eq!(row(&snapshot, "dev").status, TargetStatus::Ready);
    }

    /// P39: one target probe per process; a second is refused and spawns nothing.
    #[tokio::test]
    async fn a_second_probe_while_one_runs_is_refused() {
        let scratch = tempfile::tempdir().expect("scratch");
        let fake = fake_in(&scratch);
        real_helper(&fake, &scratch);
        let backend = Backend::memory(docker_box());
        let (_, id) = added_dev(&backend).await;
        let mut runtime = runtime_on(fake.program());
        let (tx, mut rx) = mpsc::unbounded_channel();

        let first = runtime.serve(&backend, &tx, &envelope(1, id)).await;
        assert!(matches!(first, Served::Deferred));
        assert!(runtime.target_probe_running());
        match runtime.serve(&backend, &tx, &envelope(2, id)).await {
            Served::Reply(reply) => {
                let (request, message) = refusal(reply);
                assert_eq!(request, "probe_target");
                assert!(message.contains(TARGET_PROBE_RUNNING), "{message}");
            }
            _ => panic!("the second probe is refused inline"),
        }
        runtime.finish_background(PROBE_LIMIT).await;

        let replies = drain(&mut rx);
        assert_eq!(replies.len(), 1, "{replies:?}");
        assert_eq!(replies[0].seq, 1);
        let inspects = fake
            .calls()
            .iter()
            .filter(|call| call.starts_with(&["image".to_owned(), "inspect".to_owned()]))
            .count();
        assert_eq!(inspects, 1, "one probe ran: {:?}", fake.calls());
    }

    /// P39: offline, the local target, a target of another box and an unknown id are each refused
    /// before anything is spawned, so docker is never called.
    #[tokio::test]
    async fn refusals_come_before_any_docker_call() {
        let scratch = tempfile::tempdir().expect("scratch");
        let fake = fake_in(&scratch);
        let mut runtime = runtime_on(fake.program());

        let root = tempfile::tempdir().expect("a throwaway config root");
        let message = refused(&mut runtime, &offline(&root).await, TargetId::new()).await;
        assert!(message.contains(REGISTRY_ON_SERVER_ONLY), "{message}");

        let mut data = demo_data();
        for row in &mut data.boxes {
            if row.id == ids::BOX {
                row.probed_tags.push("docker".to_owned());
            }
        }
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

        let message = refused(&mut runtime, &backend, LOCAL_TARGET_ID).await;
        assert!(
            message.contains(&probe_kind_refused(LOCAL_TARGET_NAME)),
            "{message}"
        );

        let theirs = store
            .create_target(NewTarget {
                id: TargetId::new(),
                name: "theirs".to_owned(),
                kind: TargetKind::Docker,
                locator: json!({ "image": IMAGE }),
            })
            .await
            .expect("a docker target");
        store
            .attach_child_box(NewChildBox {
                id: BoxId::new(),
                parent: other_id,
                hostname: "theirs".to_owned(),
                target: theirs.id,
            })
            .await
            .expect("attached to the other box");
        let message = refused(&mut runtime, &backend, theirs.id).await;
        assert!(
            message.contains(&target_elsewhere("theirs", "OTHER-BOX")),
            "{message}"
        );

        let message = refused(&mut runtime, &backend, TargetId::new()).await;
        assert!(message.contains("target"), "{message}");

        assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    }

    /// P39 step 6: no docker CLI is recorded on the target as its probe error, so the read says
    /// `unreachable` with `no_docker_cli`'s sentence.
    #[tokio::test]
    async fn no_docker_cli_is_recorded_as_the_probe_error() {
        let scratch = tempfile::tempdir().expect("scratch");
        let store = docker_box();
        let backend = Backend::memory(store.clone());
        let (_, id) = added_dev(&backend).await;
        let mut runtime = runtime_on(scratch.path().join("no-such-docker"));

        let report = probed(&mut runtime, &backend, id).await;
        let why = report.outcome.clone().expect_err("the probe fails");
        let sentence = no_docker_cli("\u{1f}");
        let (head, tail) = sentence.split_once('\u{1f}').expect("the detail's place");
        assert!(why.starts_with(head) && why.ends_with(tail), "{why}");

        let target = store.target(id).await.expect("the target");
        assert_eq!(target.probe_error.as_deref(), Some(why.as_str()));
        let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
        let dev = row(&snapshot, "dev");
        assert_eq!(dev.status, TargetStatus::Unreachable);
        assert!(dev.why.starts_with(head), "{}", dev.why);
    }

    /// P39 step 2: a docker target with no container box is attached under this box, then
    /// probed.
    #[tokio::test]
    async fn an_unbound_docker_target_is_attached_then_probed() {
        let scratch = tempfile::tempdir().expect("scratch");
        let fake = fake_in(&scratch);
        real_helper(&fake, &scratch);
        let store = docker_box();
        let backend = Backend::memory(store.clone());
        let target = store
            .create_target(NewTarget {
                id: TargetId::new(),
                name: "loose".to_owned(),
                kind: TargetKind::Docker,
                locator: json!({ "image": IMAGE }),
            })
            .await
            .expect("an unbound docker target");
        assert_eq!(target.box_id, None);
        let mut runtime = runtime_on(fake.program());

        let report = probed(&mut runtime, &backend, target.id).await;
        let probed = report.outcome.expect("the probe succeeds");
        assert_eq!(probed.status, TargetStatus::Ready);
        let target = store.target(target.id).await.expect("the target");
        let child = target.box_id.expect("the target is bound");
        let record = box_record(&store, child).await;
        assert_eq!(record.row.parent_box_id, Some(ids::BOX));
        assert_eq!(record.row.hostname, "loose");
        assert_eq!(record.row.os_family, Some(OsFamily::Linux));
    }

    /// P40: a child report that marks an agent `unauthenticated` gives the reply one login hint.
    #[tokio::test]
    async fn an_unauthenticated_agent_gives_one_login_hint() {
        let scratch = tempfile::tempdir().expect("scratch");
        let fake = fake_in(&scratch);
        let store = docker_box();
        let backend = Backend::memory(store.clone());
        let (snapshot, id) = added_dev(&backend).await;
        let child = row(&snapshot, "dev")
            .bound
            .clone()
            .expect("a container box")
            .id;
        let agent = store
            .agents()
            .await
            .expect("the demo registry")
            .into_iter()
            .map(|summary| summary.agent)
            .find(|agent| agent.enabled)
            .expect("an enabled agent");
        let at = Utc::now();
        canned_helper(
            &fake,
            &scratch,
            &ChildProbeReport {
                protocol: CHILD_PROBE_PROTOCOL,
                os_family: OsFamily::Linux,
                arch: "x86_64".to_owned(),
                htui_version: "9.9.9".to_owned(),
                spec_error: None,
                probe: BoxProbe {
                    box_id: child,
                    os_version: "Debian 12".to_owned(),
                    cpu: "a container CPU".to_owned(),
                    ram_mb: Some(4096),
                    gpu_present: false,
                    gpu_vendor: None,
                    tools: vec![ProbedTool {
                        name: "git".to_owned(),
                        version: "2.0".to_owned(),
                        path: "/usr/bin/git".to_owned(),
                    }],
                    probed_tags: vec!["git".to_owned()],
                    htui_version: "9.9.9".to_owned(),
                    spec_digest: "ab".repeat(32),
                    probed_at: at,
                },
                agents: vec![ChildAgentOutcome::Row(AgentBox {
                    agent_id: agent.id,
                    box_id: child,
                    enabled: false,
                    version: Some("1.2.3".to_owned()),
                    path: Some("/usr/local/bin/x".to_owned()),
                    probed_at: Some(at),
                    quota: None,
                    quota_at: None,
                    updated_at: at,
                    probe: Some(json!({ "status": "unauthenticated" })),
                })],
            },
        );
        let mut runtime = runtime_on(fake.program());

        let report = probed(&mut runtime, &backend, id).await;
        assert_eq!(
            report.outcome,
            Ok(ProbedTarget {
                status: TargetStatus::Ready,
                agents_written: 1,
            })
        );
        assert_eq!(report.login.len(), 1, "{:?}", report.login);
        assert_eq!(report.login[0].agent, agent.id);
        assert_eq!(report.login[0].agent_name, agent.name);
        assert!(
            report.login[0].command.contains(" run --rm -it"),
            "{}",
            report.login[0].command
        );
    }

    /// P39: the shell's status line names the target and the outcome, a success and a failure.
    #[tokio::test]
    async fn the_status_line_names_the_target_and_the_outcome() {
        let scratch = tempfile::tempdir().expect("scratch");
        let fake = fake_in(&scratch);
        real_helper(&fake, &scratch);
        let store = docker_box();
        let (_, id) = added_dev(&Backend::memory(store.clone())).await;

        for (program, expected) in [
            (fake.program(), "target dev probed: ready"),
            (
                scratch.path().join("no-such-docker"),
                "target dev probe failed: no usable docker CLI on this box",
            ),
        ] {
            let mut harness = Harness::over(store.clone())
                .with_agent_runtime(AgentRuntime::new(DriverFactory::new()))
                .with_docker_cli(DockerCli::at(&program));
            harness.drive().await;
            harness
                .app()
                .update(Action::Store(StoreRequest::ProbeTarget(id)));
            harness.drive_to_end().await;
            let status = harness.app().status.clone().unwrap_or_default();
            assert!(status.starts_with(expected), "{status:?}");
        }
    }

    /// The probe's request is named `probe_target`.
    #[test]
    fn the_probe_is_named() {
        assert_eq!(
            StoreRequest::ProbeTarget(TargetId::new()).name(),
            "probe_target"
        );
    }
}
