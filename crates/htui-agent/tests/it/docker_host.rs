//! MOD-44 M1 T3, M2 T3, MOD-131 M3 T2: the run container
//! (`htui_agent::docker::container::DockerHost`), its session mounts and its remote mode, driven
//! over the fake docker CLI.
//!
//! Every case pins the docker calls `DockerHost` makes, read back from the fake's call log, and
//! the state the fake keeps (containers, volumes and their labels).
#![cfg(all(feature = "test-support", target_os = "linux"))]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::container::{
    Bind, ContainerSpec, DockerHost, DockerLocator, DockerProgram, HostUser, RELAY_SOCKET,
    REMOTE_SESSION_DIR, RUN_DIR, RelaySource, RemoteRuns, SessionMounts, login_command,
};
use htui_agent::docker::testkit::FakeDocker;
use htui_agent::docker::{
    HELPER_PATH, LABEL_HELPER, RUN_ROOT, docker_unreachable, home_volume, image_gone, never_probed,
    no_docker_cli, no_image, run_dir_not_private, run_name,
};
use htui_agent::placement::{MountedDir, RelayView};
use htui_agent::probe::ProbeEnv;
use htui_core::model::{BoxId, RunId, Target, TargetBinding, TargetId, TargetKind};
use serde_json::json;
use uuid::Uuid;

const IMAGE: &str = "example/dev:1";
const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const SERVER_A: &str = "0123456789abcdef";
const SERVER_B: &str = "fedcba9876543210";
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
        probed_by: None,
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

    fn host_on_server(&self, box_id: BoxId, server_id: &str) -> DockerHost {
        DockerHost::new(
            DockerCli::at(self.fake.program()),
            box_id,
            server_id,
            USER,
            self.helper.clone(),
        )
    }

    fn host_on(&self, box_id: BoxId) -> DockerHost {
        self.host_on_server(box_id, SERVER_A)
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
        ("htui.server".to_owned(), SERVER_A.to_owned()),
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
            &format!("htui.server={SERVER_A}"),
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

/// MOD-44 M3 T2 (P38): the locator a new docker target is created with reads back as itself.
#[test]
fn a_locator_round_trips_through_to_value() {
    let locator = DockerLocator::new(IMAGE);
    assert_eq!(locator.image, IMAGE);
    assert_eq!(locator.to_value(), json!({ "image": IMAGE }));
    assert_eq!(
        DockerLocator::of(&target(locator.to_value(), None)).expect("an image"),
        locator
    );
}

/// MOD-44 M3 T2 (P39 step 4): the host on this box over a given CLI drives that CLI, runs
/// containers as this process's user, and mounts this process's own executable, canonical.
#[tokio::test]
async fn on_this_box_over_a_given_cli_is_its_program_this_user_and_this_executable() {
    let rig = Rig::new();
    let host = DockerHost::on_this_box(
        box_a(),
        SERVER_A,
        DockerProgram::At(DockerCli::at(rig.fake.program())),
    )
    .await
    .expect("a host on this box");

    assert_eq!(host.cli().program(), rig.fake.program());
    assert_eq!(host.user(), HostUser::current().expect("Linux"));
    assert_eq!(host.box_id(), box_a());
    assert_eq!(host.server_id(), SERVER_A);
    let helper = std::fs::canonicalize(std::env::current_exe().expect("the test binary"))
        .expect("the test binary is a file");
    assert_eq!(host.helper(), helper);
    assert!(
        rig.fake.calls().is_empty(),
        "finding the host runs no docker"
    );
}

/// MOD-44 M3 T2 (P39 step 4): with no `docker` on an empty `PATH`, there is no host, and the
/// sentence is [`no_docker_cli`]'s.
#[tokio::test]
async fn on_this_box_without_docker_on_the_path_is_no_docker_cli() {
    let scratch = tempfile::tempdir().expect("scratch");
    let empty = scratch.path().join("empty-path");
    std::fs::create_dir_all(&empty).expect("a directory");
    let mut env = ProbeEnv::host(scratch.path().to_path_buf()).without_versions();
    env.vars.retain(|name, _| !name.starts_with("HTUI_TOOL_"));
    env.vars
        .insert("PATH".to_owned(), empty.to_string_lossy().into_owned());

    let err = DockerHost::on_this_box(box_a(), SERVER_A, DockerProgram::OnPath(env))
        .await
        .expect_err("no docker");

    assert_eq!(err, no_docker_cli("no `docker` on PATH"));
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

/// MOD-44 R1 A-M2: a root `chown` that fails removes the container it was for (its volume keeps
/// the clone), so the next `ensure_run` makes it again and chowns it, instead of reusing a
/// container whose volumes stay root's.
#[tokio::test]
async fn a_failed_chown_removes_the_container_and_the_next_ensure_makes_it_again() {
    let rig = Rig::new();
    let run = run_id(1);
    let name = run_name(run);
    rig.fake.fail_next(
        "exec",
        1,
        "chown: changing ownership of '/htui': Operation not permitted\n",
    );

    let err = rig
        .host()
        .ensure_run(&probed(), run)
        .await
        .expect_err("the chown fails");
    assert!(err.contains("chown"), "{err}");
    assert_eq!(rig.fake.status(&name), None, "the container is gone");
    assert!(
        rig.fake.volumes().contains(&name),
        "the run volume is kept: {:?}",
        rig.fake.volumes()
    );
    let made = rig.fake.calls().len();

    rig.host().ensure_run(&probed(), run).await.expect("again");
    let calls = rig.fake.calls();
    assert_eq!(rig.fake.status(&name).as_deref(), Some("running"));
    assert_eq!(
        calls.last().map(|call| call[..4].to_vec()),
        Some(strings(&["exec", "-u", "0:0", &name])),
        "the new container is chowned: {:?}",
        &calls[made..]
    );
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
        &format!("label=htui.server={SERVER_A}"),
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
async fn held_runs_ignores_other_servers_and_unlabelled_containers_or_volumes() {
    let rig = Rig::new();
    let host_a = rig.host_on_server(box_a(), SERVER_A);
    let host_b = rig.host_on_server(box_a(), SERVER_B);

    // Server A owns runs 1 (container + volume), 2 (volume only), 3 (container only).
    for n in [1, 2, 3] {
        host_a.ensure_run(&probed(), run_id(n)).await.expect("a");
    }
    rig.docker(&["rm", "-f", &run_name(run_id(2))]);
    rig.docker(&["volume", "rm", &run_name(run_id(3))]);

    // Server B shares the exact same box_id, with container+volume (4), volume-only (5),
    // and container-only (6).
    for n in [4, 5, 6] {
        host_b.ensure_run(&probed(), run_id(n)).await.expect("b");
    }
    rig.docker(&["rm", "-f", &run_name(run_id(5))]);
    rig.docker(&["volume", "rm", &run_name(run_id(6))]);

    // A legacy/unlabelled run container and volume carrying box + role + run, without htui.server.
    let legacy = run_id(7);
    let legacy_name = run_name(legacy);
    rig.docker(&[
        "volume",
        "create",
        "--label",
        &format!("htui.box={}", box_a()),
        "--label",
        "htui.role=run",
        "--label",
        &format!("htui.run={legacy}"),
        &legacy_name,
    ]);
    rig.docker(&[
        "run",
        "-d",
        "--name",
        &legacy_name,
        "--label",
        &format!("htui.box={}", box_a()),
        "--label",
        "htui.role=run",
        "--label",
        &format!("htui.run={legacy}"),
        DIGEST,
        "2147483647",
    ]);

    assert_eq!(
        host_a.held_runs().await.expect("held a"),
        vec![run_id(1), run_id(2), run_id(3)]
    );
    assert_eq!(
        host_b.held_runs().await.expect("held b"),
        vec![run_id(4), run_id(5), run_id(6)]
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

// ---------------------------------------------------------------------------------------------
// MOD-44 M2 T3 (plan P24): the session mounts
// ---------------------------------------------------------------------------------------------

/// What `with_sessions` takes on this rig: the relay answering `socket` (none when `None`), and
/// the run directories under the scratch directory.
fn mounts(rig: &Rig, socket: Option<&str>) -> SessionMounts {
    let socket = socket.map(str::to_owned);
    let relay: RelaySource = Arc::new(move || Ok(socket.clone()));
    SessionMounts {
        relay: Some(relay),
        run_dirs: rig.run_dirs(),
    }
}

impl Rig {
    fn run_dirs(&self) -> PathBuf {
        self._scratch.path().join("runs")
    }

    fn run_dir(&self, run: RunId) -> PathBuf {
        self.run_dirs().join(run_name(run))
    }

    fn session_host(&self, socket: Option<&str>) -> DockerHost {
        self.host().with_sessions(mounts(self, socket))
    }

    fn socket(&self, name: &str) -> String {
        self._scratch
            .path()
            .join(name)
            .to_str()
            .expect("utf-8")
            .to_owned()
    }
}

fn relay_inspect(name: &str) -> Vec<String> {
    strings(&[
        "container",
        "inspect",
        "-f",
        "{{index .Config.Labels \"htui.relay\"}}",
        name,
    ])
}

/// `argv` without the `pairs` (each two adjacent arguments), which must all be in it.
fn without_pairs(argv: &[String], pairs: &[[String; 2]]) -> Vec<String> {
    let mut left = argv.to_vec();
    for pair in pairs {
        let at = left
            .windows(2)
            .position(|window| window == pair)
            .unwrap_or_else(|| panic!("{pair:?} is not in {argv:?}"));
        left.drain(at..at + 2);
    }
    left
}

#[tokio::test]
async fn with_sessions_the_create_carries_both_binds_and_the_label() {
    let rig = Rig::new();
    let run = run_id(1);
    let name = run_name(run);
    let socket = rig.socket("relay.sock");
    let host = rig.session_host(Some(&socket));

    let spec = host.run_spec(&probed(), run).expect("spec");
    let mut labels = run_labels(box_a(), run);
    labels.push(("htui.relay".to_owned(), socket.clone()));
    assert_eq!(spec.labels, labels);
    assert_eq!(
        spec.binds,
        vec![
            Bind {
                source: rig.helper.clone(),
                target: HELPER_PATH.to_owned(),
                read_only: true,
            },
            Bind {
                source: PathBuf::from(&socket),
                target: RELAY_SOCKET.to_owned(),
                read_only: false,
            },
            Bind {
                source: rig.run_dir(run),
                target: RUN_DIR.to_owned(),
                read_only: true,
            },
        ]
    );

    host.ensure_run(&probed(), run).await.expect("ensure");

    let calls = rig.fake.calls();
    let create = calls
        .iter()
        .find(|call| call.first().map(String::as_str) == Some("run"))
        .expect("a run -d");
    let added = [
        ["--label".to_owned(), format!("htui.relay={socket}")],
        [
            "--mount".to_owned(),
            format!("type=bind,src={socket},dst=/opt/htui/mcp.sock"),
        ],
        [
            "--mount".to_owned(),
            format!(
                "type=bind,src={},dst=/opt/htui/run,readonly",
                rig.run_dir(run).display()
            ),
        ],
    ];
    assert_eq!(
        without_pairs(create, &added),
        pinned_create(run, &rig.helper),
        "nothing but the two binds and the label is added"
    );
    // A fresh container is inspected once: there is no label to compare yet.
    assert_eq!(calls[0], inspect(&name));
    assert!(!calls.contains(&relay_inspect(&name)), "{calls:?}");
    // The fake mounts a bind as a symlink in the container's filesystem.
    assert_eq!(
        std::fs::read_link(rig.fake.container_dir(&name).join("opt/htui/run")).expect("link"),
        rig.run_dir(run)
    );
}

#[tokio::test]
async fn without_sessions_there_is_no_session_and_no_run_directory() {
    let rig = Rig::new();
    let run = run_id(1);
    let host = rig.host();
    assert!(host.session(run).is_none());

    host.ensure_run(&probed(), run).await.expect("ensure");
    let create = rig
        .fake
        .calls()
        .into_iter()
        .find(|call| call.first().map(String::as_str) == Some("run"))
        .expect("a run -d");
    assert_eq!(create, pinned_create(run, &rig.helper));
    assert!(!rig.run_dirs().exists());
}

#[tokio::test]
async fn a_matching_relay_label_costs_one_more_inspect() {
    let rig = Rig::new();
    let run = run_id(1);
    let name = run_name(run);
    let host = rig.session_host(Some(&rig.socket("relay.sock")));
    host.ensure_run(&probed(), run).await.expect("ensure");
    let before = rig.fake.calls().len();

    host.ensure_run(&probed(), run).await.expect("again");

    assert_eq!(
        rig.fake.calls()[before..].to_vec(),
        vec![inspect(&name), relay_inspect(&name)]
    );
}

#[tokio::test]
async fn a_relay_label_mismatch_recreates_the_container_only() {
    let rig = Rig::new();
    let run = run_id(1);
    let name = run_name(run);
    rig.session_host(Some(&rig.socket("old.sock")))
        .ensure_run(&probed(), run)
        .await
        .expect("ensure");
    let clone = rig.fake.container_dir(&name).join("htui/htui-runs/repo");
    std::fs::create_dir_all(&clone).expect("a clone");
    std::fs::write(clone.join("HEAD"), "ref: refs/heads/main\n").expect("its HEAD");
    let before = rig.fake.calls().len();

    let socket = rig.socket("new.sock");
    rig.session_host(Some(&socket))
        .ensure_run(&probed(), run)
        .await
        .expect("recreate");

    let calls = rig.fake.calls()[before..].to_vec();
    assert_eq!(
        calls[..3],
        [
            inspect(&name),
            relay_inspect(&name),
            strings(&["rm", "-f", &name])
        ]
    );
    assert!(
        !calls
            .iter()
            .any(|call| call.first().map(String::as_str) == Some("volume")
                && call.get(1).map(String::as_str) == Some("rm")),
        "the volume is kept: {calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|call| call.first().map(String::as_str) == Some("run")),
        "the container is created again: {calls:?}"
    );
    assert_eq!(rig.fake.status(&name).as_deref(), Some("running"));
    assert!(
        rig.fake
            .labels(&name)
            .contains(&("htui.relay".to_owned(), socket.clone()))
    );
    assert!(rig.fake.volumes().contains(&name));
    assert_eq!(
        std::fs::read_to_string(clone.join("HEAD")).expect("the clone survives"),
        "ref: refs/heads/main\n"
    );
}

#[tokio::test]
async fn a_container_made_without_sessions_is_recreated_with_them() {
    let rig = Rig::new();
    let run = run_id(1);
    let name = run_name(run);
    rig.host().ensure_run(&probed(), run).await.expect("ensure");
    let before = rig.fake.calls().len();

    rig.session_host(Some(&rig.socket("relay.sock")))
        .ensure_run(&probed(), run)
        .await
        .expect("recreate");

    assert_eq!(
        rig.fake.calls()[before..before + 3].to_vec(),
        vec![
            inspect(&name),
            relay_inspect(&name),
            strings(&["rm", "-f", &name])
        ]
    );
}

#[tokio::test]
async fn the_run_directory_is_private_and_removed_with_the_run() {
    use std::os::unix::fs::PermissionsExt as _;

    let rig = Rig::new();
    let run = run_id(1);
    let host = rig.session_host(Some(&rig.socket("relay.sock")));
    host.ensure_run(&probed(), run).await.expect("ensure");
    let dir = rig.run_dir(run);
    let mode = std::fs::metadata(&dir).expect("made").permissions().mode();
    assert_eq!(mode & 0o777, 0o700, "{mode:o}");

    std::fs::write(dir.join("mcp.json"), "{}").expect("a config file");
    host.remove_run(run).await.expect("remove");
    assert!(!dir.exists());
    host.remove_run(run).await.expect("again");
}

#[tokio::test]
async fn a_run_directory_that_is_not_private_is_refused_before_any_call() {
    use std::os::unix::fs::PermissionsExt as _;

    let rig = Rig::new();
    let run = run_id(1);
    let dir = rig.run_dir(run);
    std::fs::create_dir_all(&dir).expect("made");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");

    let err = rig
        .session_host(Some(&rig.socket("relay.sock")))
        .ensure_run(&probed(), run)
        .await
        .expect_err("not private");
    assert_eq!(err, run_dir_not_private(&dir));
    assert!(rig.fake.calls().is_empty(), "{:?}", rig.fake.calls());
}

#[tokio::test]
async fn a_relay_that_fails_to_open_fails_the_run_before_any_call() {
    let rig = Rig::new();
    let relay: RelaySource = Arc::new(|| Err("the relay could not bind".to_owned()));
    let host = rig.host().with_sessions(SessionMounts {
        relay: Some(relay),
        run_dirs: rig.run_dirs(),
    });
    let err = host
        .ensure_run(&probed(), run_id(1))
        .await
        .expect_err("no relay");
    assert!(err.contains("the relay could not bind"), "{err}");
    assert!(rig.fake.calls().is_empty(), "{:?}", rig.fake.calls());
}

#[test]
fn the_session_is_the_decorator_the_mounted_directory_and_the_relay() {
    let rig = Rig::new();
    let run = run_id(1);
    let session = rig
        .session_host(Some(&rig.socket("relay.sock")))
        .session(run)
        .expect("a session");
    assert_eq!(
        session.decorator.describe(),
        format!("container {}", run_name(run))
    );
    assert_eq!(
        session.mcp_dir,
        Some(MountedDir {
            here: rig.run_dir(run),
            there: PathBuf::from(RUN_DIR),
        })
    );
    assert_eq!(
        session.relay,
        Some(RelayView {
            binary: HELPER_PATH.to_owned(),
            address: RELAY_SOCKET.to_owned(),
        })
    );
    // The client runs in the run's directory on this box.
    let launch = htui_agent::launch::ResolvedLaunch {
        command: "agent".to_owned(),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        env_remove: Vec::new(),
    };
    let wrapped = session
        .decorator
        .wrap(&launch, Path::new(RUN_ROOT), true)
        .expect("wrap");
    assert_eq!(wrapped.local_cwd, rig.run_dir(run));
    assert!(wrapped.local.args.contains(&run_name(run)));
}

#[tokio::test]
async fn a_host_without_a_relay_mounts_the_run_directory_only() {
    let rig = Rig::new();
    let run = run_id(1);
    let name = run_name(run);
    let host = rig.session_host(None);
    let session = host.session(run).expect("a session");
    assert_eq!(session.relay, None);
    assert!(session.mcp_dir.is_some());

    let spec = host.run_spec(&probed(), run).expect("spec");
    assert_eq!(spec.labels, run_labels(box_a(), run));
    assert_eq!(
        spec.binds
            .iter()
            .map(|bind| bind.target.as_str())
            .collect::<Vec<_>>(),
        vec![HELPER_PATH, RUN_DIR]
    );

    // No relay field at all: no label inspect either.
    let host = rig.host().with_sessions(SessionMounts {
        relay: None,
        run_dirs: rig.run_dirs(),
    });
    assert_eq!(host.session(run).expect("a session").relay, None);
    host.ensure_run(&probed(), run).await.expect("ensure");
    let before = rig.fake.calls().len();
    host.ensure_run(&probed(), run).await.expect("again");
    assert_eq!(rig.fake.calls()[before..].to_vec(), vec![inspect(&name)]);
}

// ---------------------------------------------------------------------------------------------
// MOD-131 M3 T2 (plan P39, A1, A5): remote mode
// ---------------------------------------------------------------------------------------------

impl Rig {
    /// The remote login's `$HOME` on this rig: a directory under the scratch directory, never made.
    fn remote_home(&self) -> String {
        self._scratch
            .path()
            .join("remote-home")
            .to_str()
            .expect("utf-8")
            .to_owned()
    }

    /// `run`'s session directory on the remote: `<home>/htui-runs/<run>/.htui`.
    fn remote_session(&self, run: RunId) -> PathBuf {
        PathBuf::from(format!("{}/htui-runs/{run}/.htui", self.remote_home()))
    }

    fn remote_host_on(&self, box_id: BoxId, server_id: &str, helper: &Path) -> DockerHost {
        DockerHost::new(
            DockerCli::at(self.fake.program()),
            box_id,
            server_id,
            USER,
            helper.to_path_buf(),
        )
        .with_remote_runs(RemoteRuns {
            home: self.remote_home(),
        })
    }

    fn remote_host(&self) -> DockerHost {
        self.remote_host_on(box_a(), SERVER_A, &self.helper)
    }
}

fn helper_inspect(name: &str) -> Vec<String> {
    strings(&[
        "container",
        "inspect",
        "-f",
        "{{index .Config.Labels \"htui.helper\"}}",
        name,
    ])
}

#[test]
fn the_remote_session_directory_is_a_session_directory() {
    assert_eq!(REMOTE_SESSION_DIR, "/opt/htui/.htui");
    assert_eq!(
        Path::new(REMOTE_SESSION_DIR).file_name(),
        Some(std::ffi::OsStr::new(htui_agent::ssh::host::SESSION_DIR))
    );
    assert_eq!(LABEL_HELPER, "htui.helper");
}

#[tokio::test]
async fn remote_runs_bind_the_helper_and_the_session_directory_and_label_the_helper() {
    let rig = Rig::new();
    let run = run_id(1);
    let host = rig.remote_host();

    let spec = host.run_spec(&probed(), run).expect("spec");
    let mut labels = run_labels(box_a(), run);
    labels.push((
        "htui.helper".to_owned(),
        rig.helper.to_str().expect("utf-8").to_owned(),
    ));
    assert_eq!(spec.labels, labels, "no relay label");
    assert_eq!(
        spec.binds,
        vec![
            Bind {
                source: rig.helper.clone(),
                target: HELPER_PATH.to_owned(),
                read_only: true,
            },
            Bind {
                source: rig.remote_session(run),
                target: REMOTE_SESSION_DIR.to_owned(),
                read_only: false,
            },
        ]
    );

    host.ensure_run(&probed(), run).await.expect("ensure");

    let calls = rig.fake.calls();
    let create = calls
        .iter()
        .find(|call| call.first().map(String::as_str) == Some("run"))
        .expect("a run -d");
    let added = [
        [
            "--label".to_owned(),
            format!("htui.helper={}", rig.helper.display()),
        ],
        [
            "--mount".to_owned(),
            format!(
                "type=bind,src={},dst=/opt/htui/.htui",
                rig.remote_session(run).display()
            ),
        ],
    ];
    assert_eq!(
        without_pairs(create, &added),
        pinned_create(run, &rig.helper),
        "nothing but the session bind and the helper label is added"
    );
    // A fresh container is inspected once: there is no label to compare yet.
    assert_eq!(calls[0], inspect(&run_name(run)));
    assert!(
        !calls.contains(&helper_inspect(&run_name(run))),
        "{calls:?}"
    );
}

#[tokio::test]
async fn remote_ensure_run_makes_no_local_directory_and_inspects_the_helper_label_only() {
    let rig = Rig::new();
    let run = run_id(1);
    let name = run_name(run);
    let host = rig.remote_host();
    host.ensure_run(&probed(), run).await.expect("ensure");
    assert!(
        !Path::new(&rig.remote_home()).exists(),
        "the remote session directory is the ssh host's to make"
    );
    assert!(!rig.run_dirs().exists());
    let before = rig.fake.calls().len();

    host.ensure_run(&probed(), run).await.expect("again");

    let calls = rig.fake.calls()[before..].to_vec();
    assert_eq!(calls, vec![inspect(&name), helper_inspect(&name)]);
    assert!(!calls.contains(&relay_inspect(&name)), "{calls:?}");
}

#[tokio::test]
async fn a_helper_label_mismatch_recreates_the_container_only() {
    let rig = Rig::new();
    let run = run_id(1);
    let name = run_name(run);
    rig.remote_host()
        .ensure_run(&probed(), run)
        .await
        .expect("ensure");
    let clone = rig.fake.container_dir(&name).join("htui/htui-runs/repo");
    std::fs::create_dir_all(&clone).expect("a clone");
    std::fs::write(clone.join("HEAD"), "ref: refs/heads/main\n").expect("its HEAD");
    let before = rig.fake.calls().len();

    let helper = rig._scratch.path().join("bin").join("htui-2");
    rig.remote_host_on(box_a(), SERVER_A, &helper)
        .ensure_run(&probed(), run)
        .await
        .expect("recreate");

    let calls = rig.fake.calls()[before..].to_vec();
    assert_eq!(
        calls[..3],
        [
            inspect(&name),
            helper_inspect(&name),
            strings(&["rm", "-f", &name])
        ]
    );
    assert!(
        !calls
            .iter()
            .any(|call| call.first().map(String::as_str) == Some("volume")
                && call.get(1).map(String::as_str) == Some("rm")),
        "the volume is kept: {calls:?}"
    );
    assert_eq!(rig.fake.status(&name).as_deref(), Some("running"));
    assert!(rig.fake.labels(&name).contains(&(
        "htui.helper".to_owned(),
        helper.to_str().expect("utf-8").to_owned()
    )));
    assert_eq!(
        std::fs::read_to_string(clone.join("HEAD")).expect("the clone survives"),
        "ref: refs/heads/main\n"
    );
}

#[tokio::test]
async fn a_container_made_outside_remote_mode_is_recreated_in_it() {
    let rig = Rig::new();
    let run = run_id(1);
    let name = run_name(run);
    rig.host().ensure_run(&probed(), run).await.expect("ensure");
    let before = rig.fake.calls().len();

    rig.remote_host()
        .ensure_run(&probed(), run)
        .await
        .expect("recreate");

    assert_eq!(
        rig.fake.calls()[before..before + 3].to_vec(),
        vec![
            inspect(&name),
            helper_inspect(&name),
            strings(&["rm", "-f", &name])
        ]
    );
}

#[tokio::test]
async fn remote_remove_run_touches_no_local_path() {
    let rig = Rig::new();
    let run = run_id(1);
    let name = run_name(run);
    let host = rig.remote_host();
    host.ensure_run(&probed(), run).await.expect("ensure");
    // A directory on this box at the remote's path: remote mode never removes it.
    let session = rig.remote_session(run);
    std::fs::create_dir_all(&session).expect("made");
    let before = rig.fake.calls().len();

    host.remove_run(run).await.expect("remove");

    assert_eq!(
        rig.fake.calls()[before..].to_vec(),
        vec![
            strings(&["rm", "-f", &name]),
            strings(&["volume", "rm", &name])
        ]
    );
    assert!(session.is_dir(), "the local path is left alone");
    host.remove_run(run).await.expect("again");
}

#[tokio::test]
async fn remote_held_runs_lists_every_box_of_this_server_and_no_other_server() {
    let rig = Rig::new();
    rig.remote_host()
        .ensure_run(&probed(), run_id(1))
        .await
        .expect("box a");
    rig.remote_host_on(box_b(), SERVER_A, &rig.helper)
        .ensure_run(&probed(), run_id(2))
        .await
        .expect("box b");
    rig.remote_host_on(box_a(), SERVER_B, &rig.helper)
        .ensure_run(&probed(), run_id(3))
        .await
        .expect("server b");
    // Run 4 keeps only its volume, made by box B.
    rig.remote_host_on(box_b(), SERVER_A, &rig.helper)
        .ensure_run(&probed(), run_id(4))
        .await
        .expect("box b again");
    rig.docker(&["rm", "-f", &run_name(run_id(4))]);
    let before = rig.fake.calls().len();

    let held = rig.remote_host().held_runs().await.expect("held");

    assert_eq!(held, vec![run_id(1), run_id(2), run_id(4)]);
    let filters = [
        "--filter",
        &format!("label=htui.server={SERVER_A}"),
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

    // Outside remote mode it is today's: this box's runs only.
    assert_eq!(
        rig.host().held_runs().await.expect("local"),
        vec![run_id(1)]
    );
}

#[test]
fn remote_mode_has_no_session_and_replaces_the_session_mounts() {
    let rig = Rig::new();
    let run = run_id(1);
    assert!(rig.remote_host().session(run).is_none());

    let host = rig
        .host()
        .with_sessions(mounts(&rig, Some(&rig.socket("relay.sock"))))
        .with_remote_runs(RemoteRuns {
            home: rig.remote_home(),
        });
    assert!(host.session(run).is_none());
    let spec = host.run_spec(&probed(), run).expect("spec");
    assert_eq!(
        spec.binds
            .iter()
            .map(|bind| bind.target.as_str())
            .collect::<Vec<_>>(),
        vec![HELPER_PATH, REMOTE_SESSION_DIR]
    );
    assert!(spec.labels.iter().all(|(key, _)| key != "htui.relay"));

    // And the other way round: the session mounts replace remote mode.
    let host = rig
        .remote_host()
        .with_sessions(mounts(&rig, Some(&rig.socket("relay.sock"))));
    assert!(host.session(run).is_some());
    let spec = host.run_spec(&probed(), run).expect("spec");
    assert_eq!(
        spec.binds
            .iter()
            .map(|bind| bind.target.as_str())
            .collect::<Vec<_>>(),
        vec![HELPER_PATH, RELAY_SOCKET, RUN_DIR]
    );
}
