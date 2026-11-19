//! MOD-44 M1 T3: the run container (`htui_agent::docker::container::DockerHost`), driven over
//! the fake docker CLI.
//!
//! Every case pins the docker calls `DockerHost` makes, read back from the fake's call log, and
//! the state the fake keeps (containers, volumes and their labels).
#![cfg(all(feature = "test-support", target_os = "linux"))]

use std::path::{Path, PathBuf};

use chrono::Utc;
use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::container::{
    Bind, ContainerSpec, DockerHost, DockerLocator, HostUser, login_command,
};
use htui_agent::docker::testkit::FakeDocker;
use htui_agent::docker::{
    HELPER_PATH, RUN_ROOT, docker_unreachable, home_volume, image_gone, never_probed, no_image,
    run_name,
};
use htui_core::model::{BoxId, RunId, Target, TargetBinding, TargetId, TargetKind};
use serde_json::json;
use uuid::Uuid;

const IMAGE: &str = "example/dev:1";
const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const USER: HostUser = HostUser {
    uid: 1000,
    gid: 1001,
};

fn box_a() -> BoxId {
    BoxId::from_uuid(Uuid::from_u128(0xa))
}

fn box_b() -> BoxId {
    BoxId::from_uuid(Uuid::from_u128(0xb))
}

fn target_id() -> TargetId {
    TargetId::from_uuid(Uuid::from_u128(0x7))
}

fn run_id(n: u128) -> RunId {
    RunId::from_uuid(Uuid::from_u128(0x100 + n))
}

fn target(locator: serde_json::Value, digest: Option<&str>) -> Target {
    let now = Utc::now();
    Target {
        id: target_id(),
        name: "dev-image".to_owned(),
        kind: TargetKind::Docker,
        locator,
        box_id: None,
        probed_at: digest.map(|_| now),
        probe_error: None,
        image_digest: digest.map(str::to_owned),
        retired_at: None,
        created_at: now,
        updated_at: now,
    }
}

fn binding(locator: serde_json::Value, digest: Option<&str>) -> TargetBinding {
    TargetBinding {
        target: target(locator, digest),
        bound: None,
        host: None,
    }
}

fn probed() -> TargetBinding {
    binding(json!({ "image": IMAGE }), Some(DIGEST))
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

/// A fake docker with the probed image present, and a host on box A over it.
struct Rig {
    _scratch: tempfile::TempDir,
    fake: FakeDocker,
    helper: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let scratch = tempfile::tempdir().expect("scratch");
        let fake = FakeDocker::new(scratch.path().join("docker"));
        fake.add_image(IMAGE, DIGEST);
        let helper = scratch.path().join("bin").join("htui");
        Self {
            _scratch: scratch,
            fake,
            helper,
        }
    }

    fn host_on(&self, box_id: BoxId) -> DockerHost {
        DockerHost::new(
            DockerCli::at(self.fake.program()),
            box_id,
            USER,
            self.helper.clone(),
        )
    }

    fn host(&self) -> DockerHost {
        self.host_on(box_a())
    }

    /// Runs the fake CLI directly, to make state `DockerHost` would not make.
    fn docker(&self, args: &[&str]) {
        let status = std::process::Command::new(self.fake.program())
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("run the fake docker");
        assert!(status.success(), "fake docker {args:?}");
    }
}

fn run_labels(box_id: BoxId, run: RunId) -> Vec<(String, String)> {
    vec![
        ("htui.box".to_owned(), box_id.to_string()),
        ("htui.role".to_owned(), "run".to_owned()),
        ("htui.run".to_owned(), run.to_string()),
        ("htui.target".to_owned(), target_id().to_string()),
    ]
}

/// The `run -d` argv of P3 for `run` on box A, with `helper` bound.
fn pinned_create(run: RunId, helper: &Path) -> Vec<String> {
    let name = run_name(run);
    let home = home_volume(target_id());
    let mut argv = strings(&["run", "-d", "--name", &name]);
    for (key, value) in run_labels(box_a(), run) {
        argv.extend(["--label".to_owned(), format!("{key}={value}")]);
    }
    argv.extend(strings(&[
        "--init",
        "--pull",
        "never",
        "--user",
        "1000:1001",
        "-e",
        "HOME=/home/htui",
        "--workdir",
        "/htui",
        "--mount",
        &format!("type=volume,src={name},dst=/htui"),
        "--mount",
        &format!("type=volume,src={home},dst=/home/htui"),
        "--mount",
        &format!(
            "type=bind,src={},dst=/opt/htui/bin/htui,readonly",
            helper.display()
        ),
        "--entrypoint",
        "sleep",
        DIGEST,
        "2147483647",
    ]));
    argv
}

fn inspect(name: &str) -> Vec<String> {
    strings(&["container", "inspect", "-f", "{{.State.Status}}", name])
}

#[tokio::test]
async fn a_fresh_run_issues_the_pinned_sequence() {
    let rig = Rig::new();
    let run = run_id(1);
    let name = run_name(run);
    let home = home_volume(target_id());
    let (b, t, r) = (box_a(), target_id(), run);

    rig.host().ensure_run(&probed(), run).await.expect("ensure");

    let want = vec![
        inspect(&name),
        strings(&["image", "inspect", "--format", "{{.Id}}", DIGEST]),
        strings(&[
            "volume",
            "create",
            "--label",
            &format!("htui.box={b}"),
            "--label",
            "htui.role=run",
            "--label",
            &format!("htui.run={r}"),
            "--label",
            &format!("htui.target={t}"),
            &name,
        ]),
        strings(&[
            "volume",
            "create",
            "--label",
            &format!("htui.box={b}"),
            "--label",
            "htui.role=home",
            "--label",
            &format!("htui.target={t}"),
            &home,
        ]),
        pinned_create(run, &rig.helper),
        strings(&[
            "exec",
            "-u",
            "0:0",
            &name,
            "chown",
            "1000:1001",
            "/htui",
            "/home/htui",
        ]),
    ];
    assert_eq!(rig.fake.calls(), want);
    assert_eq!(rig.fake.status(&name).as_deref(), Some("running"));
}

#[tokio::test]
async fn a_running_container_is_used_as_it_is() {
    let rig = Rig::new();
    let run = run_id(1);
    let name = run_name(run);
    rig.fake.set_status(&name, "running");

    rig.host().ensure_run(&probed(), run).await.expect("ensure");

    assert_eq!(rig.fake.calls(), vec![inspect(&name)]);
}

#[tokio::test]
async fn an_exited_or_created_container_is_started() {
    for status in ["exited", "created"] {
        let rig = Rig::new();
        let run = run_id(1);
        let name = run_name(run);
        rig.fake.set_status(&name, status);

        rig.host().ensure_run(&probed(), run).await.expect("ensure");

        assert_eq!(
            rig.fake.calls(),
            vec![inspect(&name), strings(&["start", &name])],
            "{status}"
        );
        assert_eq!(rig.fake.status(&name).as_deref(), Some("running"));
    }
}

#[tokio::test]
async fn a_target_never_probed_is_refused_before_any_call() {
    let rig = Rig::new();
    let err = rig
        .host()
        .ensure_run(&binding(json!({ "image": IMAGE }), None), run_id(1))
        .await
        .expect_err("never probed");
    assert_eq!(err, never_probed("dev-image"));
    assert!(rig.fake.calls().is_empty());
}

#[tokio::test]
async fn a_locator_without_an_image_is_refused() {
    let rig = Rig::new();
    for locator in [json!({}), json!({ "image": "" }), json!({ "image": 7 })] {
        let err = rig
            .host()
            .ensure_run(&binding(locator.clone(), Some(DIGEST)), run_id(1))
            .await
            .expect_err("no image");
        assert_eq!(err, no_image("dev-image"), "{locator}");
    }
    assert!(rig.fake.calls().is_empty());

    let err = DockerLocator::of(&target(json!({ "image": " " }), None)).expect_err("blank");
    assert_eq!(err, no_image("dev-image"));
    let locator = DockerLocator::of(&target(json!({ "image": IMAGE }), None)).expect("image");
    assert_eq!(locator.image, IMAGE);
}

#[tokio::test]
async fn an_image_gone_from_this_box_is_refused_and_creates_nothing() {
    let rig = Rig::new();
    let gone = "sha256:fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
    let run = run_id(1);
    let name = run_name(run);

    let err = rig
        .host()
        .ensure_run(&binding(json!({ "image": IMAGE }), Some(gone)), run)
        .await
        .expect_err("image gone");

    assert_eq!(err, image_gone("dev-image", IMAGE, gone));
    assert_eq!(
        rig.fake.calls(),
        vec![
            inspect(&name),
            strings(&["image", "inspect", "--format", "{{.Id}}", gone]),
        ]
    );
    assert!(rig.fake.volumes().is_empty());
    assert_eq!(rig.fake.status(&name), None);
}

#[tokio::test]
async fn a_daemon_that_is_down_is_its_sentence() {
    let rig = Rig::new();
    let line = "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?";
    rig.fake
        .fail_next("container inspect", 1, &format!("{line}\n"));

    let err = rig
        .host()
        .ensure_run(&probed(), run_id(1))
        .await
        .expect_err("down");

    assert_eq!(err, docker_unreachable(line));
}

#[tokio::test]
async fn a_name_conflict_on_create_is_inspected_once_more() {
    let rig = Rig::new();
    let run = run_id(1);
    let name = run_name(run);
    // A racing creator: the first inspect sees nothing, then `run -d` meets its container.
    rig.fake.set_status(&name, "running");
    rig.fake.fail_next(
        "container inspect",
        1,
        &format!("Error response from daemon: No such container: {name}\n"),
    );

    rig.host().ensure_run(&probed(), run).await.expect("ensure");

    let calls = rig.fake.calls();
    let subs: Vec<&str> = calls.iter().map(|call| call[0].as_str()).collect();
    assert_eq!(
        subs,
        ["container", "image", "volume", "volume", "run", "container"]
    );
    assert_eq!(calls[4], pinned_create(run, &rig.helper));
    assert_eq!(calls[5], inspect(&name));

    // The racer's container is exited: it is started.
    let rig = Rig::new();
    rig.fake.set_status(&name, "exited");
    rig.fake.fail_next(
        "container inspect",
        1,
        &format!("Error response from daemon: No such container: {name}\n"),
    );
    rig.host().ensure_run(&probed(), run).await.expect("ensure");
    let calls = rig.fake.calls();
    assert_eq!(calls.last(), Some(&strings(&["start", &name])));
    assert_eq!(calls.len(), 7);
}

#[tokio::test]
async fn a_failed_create_is_dockers_line() {
    let rig = Rig::new();
    rig.fake.fail_next(
        "run",
        125,
        "docker: Error response from daemon: boom\x1b[2J\n",
    );

    let err = rig
        .host()
        .ensure_run(&probed(), run_id(1))
        .await
        .expect_err("run fails");

    assert!(err.starts_with("docker run failed: "), "{err}");
    assert!(err.contains("boom\\u{1b}[2J"), "{err}");
}

#[tokio::test]
async fn remove_run_is_idempotent() {
    let rig = Rig::new();
    let run = run_id(1);
    let name = run_name(run);
    let host = rig.host();
    host.ensure_run(&probed(), run).await.expect("ensure");
    let before = rig.fake.calls().len();

    host.remove_run(run).await.expect("remove");

    assert_eq!(
        rig.fake.calls()[before..].to_vec(),
        vec![
            strings(&["rm", "-f", &name]),
            strings(&["volume", "rm", &name]),
        ]
    );
    assert_eq!(rig.fake.status(&name), None);
    assert_eq!(rig.fake.volumes(), vec![home_volume(target_id())]);

    // Again: the volume is gone ("no such volume"), and that is done.
    host.remove_run(run).await.expect("again");

    // A daemon that says "No such container" to `rm -f` is done too.
    rig.fake.fail_next(
        "rm",
        1,
        &format!("Error response from daemon: No such container: {name}\n"),
    );
    host.remove_run(run).await.expect("no such container");
}

#[tokio::test]
async fn remove_run_reports_other_failures() {
    let rig = Rig::new();
    rig.fake.fail_next(
        "volume rm",
        1,
        "Error response from daemon: volume is in use\n",
    );

    let err = rig.host().remove_run(run_id(1)).await.expect_err("in use");

    assert!(err.starts_with("docker volume rm failed: "), "{err}");
}

#[tokio::test]
async fn held_runs_reads_containers_and_volumes_of_this_box_only() {
    let rig = Rig::new();
    let host = rig.host();
    for n in [1, 2, 4] {
        host.ensure_run(&probed(), run_id(n)).await.expect("ensure");
    }
    rig.host_on(box_b())
        .ensure_run(&probed(), run_id(3))
        .await
        .expect("box b");
    // Run 2 keeps only its volume, run 4 only its container.
    rig.docker(&["rm", "-f", &run_name(run_id(2))]);
    rig.docker(&["volume", "rm", &run_name(run_id(4))]);
    // A run label that is no run id, and a home volume: neither is a held run.
    rig.docker(&[
        "volume",
        "create",
        "--label",
        &format!("htui.box={}", box_a()),
        "--label",
        "htui.role=run",
        "--label",
        "htui.run=not-a-run",
        "odd",
    ]);
    let before = rig.fake.calls().len();

    let held = host.held_runs().await.expect("held");

    assert_eq!(held, vec![run_id(1), run_id(2), run_id(4)]);
    let filters = [
        "--filter",
        &format!("label=htui.box={}", box_a()),
        "--filter",
        "label=htui.role=run",
        "--format",
        "{{.Label \"htui.run\"}}",
    ];
    let mut ps = strings(&["ps", "-a"]);
    ps.extend(strings(&filters));
    let mut ls = strings(&["volume", "ls"]);
    ls.extend(strings(&filters));
    assert_eq!(rig.fake.calls()[before..].to_vec(), vec![ps, ls]);

    assert_eq!(
        rig.host_on(box_b()).held_runs().await.expect("b"),
        vec![run_id(3)]
    );
}

#[tokio::test]
async fn every_label_carries_this_boxs_id() {
    let rig = Rig::new();
    let run = run_id(1);
    let host = rig.host();
    host.ensure_run(&probed(), run).await.expect("ensure");

    assert_eq!(rig.fake.labels(&run_name(run)), run_labels(box_a(), run));
    assert_eq!(
        rig.fake.volume_labels(&run_name(run)),
        run_labels(box_a(), run)
    );
    assert_eq!(
        rig.fake.volume_labels(&home_volume(target_id())),
        vec![
            ("htui.box".to_owned(), box_a().to_string()),
            ("htui.role".to_owned(), "home".to_owned()),
            ("htui.target".to_owned(), target_id().to_string()),
        ]
    );

    let spec = host.run_spec(&probed(), run).expect("spec");
    assert!(
        spec.labels
            .iter()
            .any(|(key, value)| key == "htui.box" && *value == box_a().to_string())
    );
}

#[tokio::test]
async fn ensure_home_creates_the_labelled_volume() {
    let rig = Rig::new();
    rig.host().ensure_home(target_id()).await.expect("home");
    rig.host().ensure_home(target_id()).await.expect("again");
    assert_eq!(rig.fake.volumes(), vec![home_volume(target_id())]);
}

#[test]
fn the_run_spec_and_its_create_argv_are_pinned() {
    let rig = Rig::new();
    let host = rig.host();
    let run = run_id(1);
    let spec = host.run_spec(&probed(), run).expect("spec");
    assert_eq!(
        spec,
        ContainerSpec {
            name: run_name(run),
            labels: run_labels(box_a(), run),
            image: DIGEST.to_owned(),
            volumes: vec![
                (run_name(run), RUN_ROOT.to_owned()),
                (home_volume(target_id()), "/home/htui".to_owned()),
            ],
            binds: vec![Bind {
                source: rig.helper.clone(),
                target: HELPER_PATH.to_owned(),
                read_only: true,
            }],
            workdir: RUN_ROOT.to_owned(),
        }
    );
    assert_eq!(host.create_argv(&spec), pinned_create(run, &rig.helper));
    assert_eq!(host.user(), USER);
    assert_eq!(host.cli().program(), rig.fake.program());
}

#[test]
fn create_argv_binds_the_helper_read_only() {
    let rig = Rig::new();
    let host = rig.host();
    let mut spec = host.run_spec(&probed(), run_id(1)).expect("spec");
    let argv = host.create_argv(&spec);
    let want = format!(
        "type=bind,src={},dst={HELPER_PATH},readonly",
        rig.helper.display()
    );
    let at = argv.iter().position(|arg| *arg == want).expect("the bind");
    assert_eq!(argv[at - 1], "--mount");

    // A writable bind has no `readonly`, and a source with a comma is quoted as a CSV field.
    spec.binds = vec![Bind {
        source: PathBuf::from("/relay/a,b"),
        target: "/relay".to_owned(),
        read_only: false,
    }];
    let argv = host.create_argv(&spec);
    assert!(
        argv.iter()
            .any(|arg| arg == "type=bind,\"src=/relay/a,b\",dst=/relay"),
        "{argv:?}"
    );
}

#[test]
fn the_login_command_is_pinned() {
    let target = target_id();
    assert_eq!(
        login_command(Path::new("/usr/bin/docker"), USER, target, IMAGE),
        format!(
            "/usr/bin/docker run --rm -it --user 1000:1001 -e HOME=/home/htui -v \
             htui-home-{target}:/home/htui --entrypoint sh example/dev:1 -l"
        )
    );
}

#[tokio::test]
async fn the_channel_runs_in_the_run_container_at_the_run_root() {
    let rig = Rig::new();
    let run = run_id(1);
    let host = rig.host();
    host.ensure_run(&probed(), run).await.expect("ensure");
    let channel = host.channel(run);
    assert_eq!(
        htui_agent::target_channel::TargetChannel::describe(&channel),
        format!("container {}", run_name(run))
    );
}
