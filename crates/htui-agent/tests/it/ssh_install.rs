//! MOD-131 M4 T3: the install site of an ssh or ssh_docker target
//! (`htui_agent::ssh::install`), over the fake ssh and, for ssh_docker, the fake docker on the
//! fake remote's `PATH` (`FakeSsh::docker`).
//!
//! One stand-in helper serves both places: uploaded to the fake remote, and the fake docker's
//! `helper` inside the install container. It answers `--version`, and to `target-install` it keeps
//! its input in `$HOME/.facts-in` and prints a canned facts report whose `@HOME@` is its own
//! `$HOME`, so each place reports the root under its own home.
#![cfg(all(feature = "test-support", target_os = "linux"))]

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{TimeZone, Utc};
use htui_agent::docker::channel::DockerChannel;
use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::testkit::FakeDocker;
use htui_agent::docker::{
    HELPER_PATH, HOME_DIR, LABEL_BOX, LABEL_ROLE, LABEL_TARGET, ROLE_INSTALL, home_volume,
    install_name,
};
use htui_agent::install::target::{
    TARGET_INSTALL_PROTOCOL, TargetInstallAnswer, TargetInstallInput, TargetInstallReport,
    TargetInstallRequest, UPLOAD_ARCHIVE_SCRIPT, target_install_kind_refused,
    target_install_root_not_kept,
};
use htui_agent::install::{Manifest, RootFacts};
use htui_agent::probe::platform_key;
use htui_agent::ssh::cli::SshCli;
use htui_agent::ssh::host::{HelperBinary, SshHost};
use htui_agent::ssh::install::{InstallSite, open};
use htui_agent::ssh::testkit::FakeSsh;
use htui_agent::ssh::{SshDest, remote_platform_mismatch, ssh_docker_user_namespace};
use htui_agent::target_channel::{ExecSpec, StdinFrom, StdoutTo, TargetChannel};
use htui_core::fixtures::ids;
use htui_core::model::{BoxId, Target, TargetBinding, TargetId, TargetKind, target_not_bound};
use serde_json::json;
use uuid::Uuid;

use crate::write_executable::write_executable;

const HOST: &str = "h";
const IMAGE: &str = "example/dev:1";
const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const ARCH: &str = std::env::consts::ARCH;
const ID: &str = "demo-acp";

fn target_id() -> TargetId {
    TargetId::from_uuid(Uuid::from_u128(0x7))
}

fn bound_box() -> BoxId {
    BoxId::from_uuid(Uuid::from_u128(0xc0))
}

/// A target of `kind` on `HOST` (from `IMAGE` for ssh_docker), bound to `bound`.
fn binding(kind: TargetKind, bound: Option<BoxId>) -> TargetBinding {
    let at = Utc
        .with_ymd_and_hms(2026, 11, 26, 9, 30, 0)
        .single()
        .expect("a valid instant");
    let locator = match kind {
        TargetKind::SshDocker | TargetKind::Docker => json!({ "host": HOST, "image": IMAGE }),
        _ => json!({ "host": HOST }),
    };
    TargetBinding {
        target: Target {
            id: target_id(),
            name: "remote-dev".to_owned(),
            kind,
            locator,
            box_id: bound,
            probed_at: None,
            probed_by: None,
            probe_error: None,
            image_digest: None,
            retired_at: None,
            created_at: at,
            updated_at: at,
        },
        bound: None,
        host: None,
    }
}

/// The facts report the stand-in helper prints, `@HOME@` standing for its `$HOME`.
fn facts_template(root: &str) -> String {
    let report = TargetInstallReport {
        protocol: TARGET_INSTALL_PROTOCOL,
        answer: TargetInstallAnswer::Facts(RootFacts {
            root: PathBuf::from(root),
            home: PathBuf::from("@HOME@"),
            platform: platform_key(),
            existing_versions: Vec::new(),
            manifest: Manifest::default(),
            available_bytes: Some(1 << 30),
        }),
    };
    serde_json::to_string(&report).expect("the report serialises")
}

/// A fake ssh in a short scratch directory under `/tmp` whose host `h` is Linux on this box's
/// architecture, with the fake docker first on its `PATH` and `IMAGE` present there.
struct Rig {
    scratch: tempfile::TempDir,
    ssh: FakeSsh,
    docker: FakeDocker,
    helper: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let scratch = tempfile::Builder::new()
            .prefix("s")
            .tempdir_in("/tmp")
            .expect("scratch");
        let ssh = FakeSsh::new(scratch.path().join("f"));
        ssh.platform(HOST, "Linux", ARCH, "machine.example");
        let docker = FakeDocker::new(scratch.path().join("d"));
        docker.add_image(IMAGE, DIGEST);
        ssh.docker(HOST, &docker.program());
        let rig = Self {
            helper: scratch.path().join("b").join("htui"),
            scratch,
            ssh,
            docker,
        };
        rig.facts_at("@HOME@/.local/share/htui/agents");
        rig
    }

    fn path(&self, name: &str) -> PathBuf {
        self.scratch.path().join(name)
    }

    /// The helper, on the remote and in the image, reports the root `root`.
    fn facts_at(&self, root: &str) {
        std::fs::write(self.path("facts.json"), facts_template(root)).expect("the canned facts");
        let script = format!(
            "#!/bin/sh\ncase $1 in\n  --version) echo 'htui 9.9.9' ;;\n  target-install) cat \
             >\"$HOME/.facts-in\"; sed \"s|@HOME@|$HOME|g\" '{}' ;;\n  *) exit 2 ;;\nesac\n",
            self.path("facts.json").display()
        );
        write_executable(&self.helper, &script);
        self.docker.helper(&script);
    }

    fn cli(&self) -> SshCli {
        SshCli::at(self.ssh.program()).with_control_dir(self.path("c"))
    }

    async fn host(&self) -> SshHost {
        let helper = HelperBinary::at(&self.helper)
            .await
            .expect("the fake helper hashes");
        SshHost::new(self.cli(), ids::BOX, "install-server", helper)
    }

    async fn open(&self, host: &SshHost, binding: &TargetBinding) -> Result<InstallSite, String> {
        open(host, binding, ID, &self.path("p")).await
    }

    /// `h`'s home, canonical, as its `$HOME` names it.
    fn home(&self) -> PathBuf {
        std::fs::create_dir_all(self.ssh.home(HOST)).expect("the fake home");
        std::fs::canonicalize(self.ssh.home(HOST)).expect("the home")
    }

    /// Each ssh call as the step it is, in order; a call of no step here is left out.
    fn steps(&self) -> Vec<String> {
        self.ssh
            .calls()
            .iter()
            .filter_map(|call| {
                let cmd = call.last().map_or("", String::as_str);
                let step = if cmd.contains("htui-docker") {
                    "docker"
                } else if cmd.contains("uname -s") {
                    "platform"
                } else if cmd.contains("cat >") {
                    "upload"
                } else if cmd.contains("target-install") {
                    "facts"
                } else if cmd.contains("--version") {
                    "version"
                } else {
                    return None;
                };
                Some(step.to_owned())
            })
            .collect()
    }

    /// Each docker call as its subcommand, an exec's helper verb after it.
    fn docker_steps(&self) -> Vec<String> {
        self.docker
            .calls()
            .iter()
            .map(|call| match call.first().map(String::as_str) {
                Some(group @ ("image" | "volume" | "container")) => {
                    format!("{group} {}", call.get(1).map_or("", String::as_str))
                }
                Some("exec") if call.iter().any(|arg| arg == "chown") => "exec chown".to_owned(),
                Some("exec") => {
                    let verb = call
                        .iter()
                        .position(|arg| arg == HELPER_PATH)
                        .and_then(|at| call.get(at + 1))
                        .map_or("?", String::as_str);
                    format!("exec {verb}")
                }
                Some(first) => first.to_owned(),
                None => String::new(),
            })
            .collect()
    }

    fn run_calls(&self) -> Vec<Vec<String>> {
        self.docker
            .calls()
            .into_iter()
            .filter(|call| call.first().map(String::as_str) == Some("run"))
            .collect()
    }

    /// What the helper in container `name` was sent.
    fn facts_input_in(&self, name: &str) -> TargetInstallInput {
        let path = self.docker.container_dir(name).join("home/htui/.facts-in");
        serde_json::from_slice(&std::fs::read(path).expect("the helper kept its input"))
            .expect("the input parses")
    }
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

/// `id -<flag>` of this process: the fake remote's login is this box's user.
fn id(flag: &str) -> String {
    let out = std::process::Command::new("id")
        .arg(flag)
        .output()
        .expect("id runs");
    String::from_utf8(out.stdout)
        .expect("utf-8")
        .trim()
        .to_owned()
}

/// `UPLOAD_ARCHIVE_SCRIPT` of `local` to `remote` through `channel`.
async fn upload(channel: &dyn TargetChannel, local: &Path, remote: &Path) {
    let spec = ExecSpec {
        verb: "upload archive",
        argv: vec![
            "sh".to_owned(),
            "-c".to_owned(),
            UPLOAD_ARCHIVE_SCRIPT.to_owned(),
            "htui-up".to_owned(),
            remote.to_string_lossy().into_owned(),
        ],
        stdin: StdinFrom::File {
            path: local.to_path_buf(),
            offset: 0,
        },
        stdout: StdoutTo::Tail,
        timeout: Duration::from_secs(60),
    };
    let out = channel.exec(&spec).await.expect("the upload runs");
    assert!(out.ok(), "{out:?}");
}

/// `argv` through `channel`, its stdout.
async fn say(channel: &dyn TargetChannel, argv: &[&str]) -> String {
    let spec = ExecSpec {
        verb: "say",
        argv: strings(argv),
        stdin: StdinFrom::Null,
        stdout: StdoutTo::Tail,
        timeout: Duration::from_secs(60),
    };
    let out = channel.exec(&spec).await.expect("the command runs");
    assert!(out.ok(), "{out:?}");
    out.stdout
}

/// Waits until `docker` no longer knows `container`, up to five seconds.
async fn gone(docker: &FakeDocker, container: &str) -> bool {
    for _ in 0..100 {
        if docker.status(container).is_none() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

// ---------------------------------------------------------------------------------------------
// ssh
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn ssh_open_checks_the_platform_uploads_the_helper_once_and_runs_it() {
    let rig = Rig::new();
    let host = rig.host().await;
    let bound = binding(TargetKind::Ssh, Some(bound_box()));

    let site = rig.open(&host, &bound).await.expect("the site opens");

    assert_eq!(
        rig.steps(),
        strings(&["platform", "upload", "version", "facts"]),
        "{:?}",
        rig.ssh.calls()
    );
    assert_eq!(site.place(), HOST);
    assert_eq!(site.helper(), host.helper().remote_path());
    assert_eq!(site.container(), None);
    assert!(
        !site.site().relative_root,
        "an ssh site compares roots as they are (A12)"
    );
    let home = rig.home();
    assert_eq!(site.facts().home, home);
    assert_eq!(site.facts().root, home.join(".local/share/htui/agents"));
    let input: TargetInstallInput = serde_json::from_slice(
        &std::fs::read(home.join(".facts-in")).expect("the helper kept its input"),
    )
    .expect("the input parses");
    assert_eq!(
        input.request,
        TargetInstallRequest::Facts { id: ID.to_owned() }
    );
    site.close().await;

    // A second site finds the helper there: no upload.
    let again = rig.open(&host, &bound).await.expect("the site opens again");
    assert_eq!(
        rig.steps(),
        strings(&[
            "platform", "upload", "version", "facts", "platform", "version", "facts"
        ]),
        "{:?}",
        rig.ssh.calls()
    );
    again.close().await;
    assert!(rig.docker.calls().is_empty(), "{:?}", rig.docker.calls());
}

#[tokio::test]
async fn ssh_a_remote_of_another_arch_is_refused_before_the_upload() {
    let rig = Rig::new();
    let other = if ARCH == "aarch64" {
        "x86_64"
    } else {
        "aarch64"
    };
    rig.ssh.platform(HOST, "Linux", other, "machine.example");
    let host = rig.host().await;
    let bound = binding(TargetKind::Ssh, Some(bound_box()));

    let error = rig.open(&host, &bound).await.expect_err("another arch");

    assert_eq!(
        error,
        remote_platform_mismatch(
            "remote-dev",
            &format!("Linux {other}"),
            &format!("Linux {ARCH}")
        )
    );
    assert_eq!(rig.steps(), strings(&["platform"]), "{:?}", rig.ssh.calls());
}

#[tokio::test]
async fn an_unbound_target_is_refused_before_any_call() {
    let rig = Rig::new();
    let host = rig.host().await;
    for kind in [TargetKind::Ssh, TargetKind::SshDocker] {
        let error = rig
            .open(&host, &binding(kind, None))
            .await
            .expect_err("unbound");
        assert_eq!(error, target_not_bound("remote-dev"));
    }
    assert!(rig.ssh.calls().is_empty(), "{:?}", rig.ssh.calls());
}

#[tokio::test]
async fn another_kind_is_refused_before_any_call() {
    let rig = Rig::new();
    let host = rig.host().await;
    for kind in [TargetKind::Docker, TargetKind::Local] {
        let error = rig
            .open(&host, &binding(kind, Some(bound_box())))
            .await
            .expect_err("not an ssh kind");
        assert_eq!(error, target_install_kind_refused("remote-dev", kind));
    }
    assert!(rig.ssh.calls().is_empty(), "{:?}", rig.ssh.calls());
}

#[tokio::test]
async fn ssh_an_upload_through_the_site_lands_in_the_fake_home() {
    let rig = Rig::new();
    let host = rig.host().await;
    let site = rig
        .open(&host, &binding(TargetKind::Ssh, Some(bound_box())))
        .await
        .expect("the site opens");
    let local = rig.path("archive.zip");
    std::fs::write(&local, b"PK\x03\x04 an archive").expect("the local archive");
    let remote = site.facts().root.join(".staging/demo-acp-1.0.0-n.archive");

    upload(site.channel(), &local, &remote).await;

    assert!(remote.starts_with(rig.home()), "{}", remote.display());
    assert_eq!(
        std::fs::read(&remote).expect("the upload landed"),
        b"PK\x03\x04 an archive"
    );
    site.close().await;
}

// ---------------------------------------------------------------------------------------------
// ssh_docker
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn ssh_docker_open_starts_a_labelled_install_container_and_close_removes_it() {
    let rig = Rig::new();
    let host = rig.host().await;
    let bound = binding(TargetKind::SshDocker, Some(bound_box()));

    let site = rig.open(&host, &bound).await.expect("the site opens");

    assert_eq!(
        rig.docker_steps(),
        strings(&[
            "info",
            "image inspect",
            "volume create",
            "run",
            "exec chown",
            "exec --version",
            "exec target-install",
        ]),
        "{:?}",
        rig.docker.calls()
    );
    let steps = rig.steps();
    assert_eq!(
        steps.iter().take(3).cloned().collect::<Vec<_>>(),
        strings(&["platform", "upload", "version"]),
        "{steps:?}"
    );
    assert!(
        steps.iter().skip(3).all(|step| step == "docker"),
        "{steps:?}"
    );

    let name = site.container().expect("an install container").to_owned();
    let prefix = format!("{}-", install_name(target_id()));
    let suffix = name.strip_prefix(&prefix).expect("named after the target");
    assert_eq!(suffix.len(), 12, "{name}");
    assert!(suffix.chars().all(|c| c.is_ascii_hexdigit()), "{name}");
    assert_eq!(rig.docker.status(&name).as_deref(), Some("running"));
    let labels = rig.docker.labels(&name);
    for (key, value) in [
        (LABEL_ROLE, ROLE_INSTALL.to_owned()),
        (LABEL_TARGET, target_id().to_string()),
        (LABEL_BOX, ids::BOX.to_string()),
    ] {
        assert!(
            labels.contains(&(key.to_owned(), value.clone())),
            "{key}={value} in {labels:?}"
        );
    }
    let run = rig.run_calls().pop().expect("the run call");
    let volume = format!(
        "type=volume,src={},dst={HOME_DIR}",
        home_volume(target_id())
    );
    assert!(run.contains(&volume), "{run:?}");
    let helper = format!("{}/{}", rig.home().display(), host.helper().remote_path());
    let bind = format!("type=bind,src={helper},dst={HELPER_PATH},readonly");
    assert!(run.contains(&bind), "{run:?}");
    let user = format!("{}:{}", id("-u"), id("-g"));
    assert!(
        run.windows(2)
            .any(|pair| pair[0] == "--user" && pair[1] == user),
        "{run:?}"
    );
    assert!(run.contains(&DIGEST.to_owned()), "{run:?}");

    assert_eq!(site.place(), format!("image {IMAGE} on {HOST}"));
    assert_eq!(site.helper(), HELPER_PATH);
    assert!(
        site.site().relative_root,
        "an install container compares roots relative to the homes (A11)"
    );
    let home = rig.docker.container_dir(&name).join("home/htui");
    assert_eq!(site.facts().home, home);
    assert_eq!(site.facts().root, home.join(".local/share/htui/agents"));
    assert_eq!(
        rig.facts_input_in(&name).request,
        TargetInstallRequest::Facts { id: ID.to_owned() }
    );

    site.close().await;
    assert_eq!(rig.docker.status(&name), None);
    assert_eq!(rig.docker_steps().last().map(String::as_str), Some("rm"));
    assert_eq!(rig.docker.volumes(), vec![home_volume(target_id())]);
}

#[tokio::test]
async fn ssh_docker_a_dropped_site_removes_its_container() {
    let rig = Rig::new();
    let host = rig.host().await;
    let site = rig
        .open(&host, &binding(TargetKind::SshDocker, Some(bound_box())))
        .await
        .expect("the site opens");
    let name = site.container().expect("an install container").to_owned();

    drop(site);

    assert!(gone(&rig.docker, &name).await, "{:?}", rig.docker.calls());
}

#[tokio::test]
async fn ssh_docker_an_upload_into_the_home_is_found_by_the_next_container() {
    let rig = Rig::new();
    let host = rig.host().await;
    let bound = binding(TargetKind::SshDocker, Some(bound_box()));
    let first = rig.open(&host, &bound).await.expect("the site opens");
    let local = rig.path("archive.zip");
    std::fs::write(&local, b"PK\x03\x04 kept").expect("the local archive");
    let remote = first.facts().root.join(".staging/demo-acp-1.0.0-n.archive");
    upload(first.channel(), &local, &remote).await;
    let relative = remote
        .strip_prefix(&first.facts().home)
        .expect("under the home")
        .to_path_buf();
    let first_name = first.container().expect("a container").to_owned();
    first.close().await;
    assert_eq!(rig.docker.status(&first_name), None);

    let next = rig.open(&host, &bound).await.expect("the next site opens");
    assert_ne!(next.container(), Some(first_name.as_str()));
    let there = Path::new(HOME_DIR).join(&relative);
    let said = say(
        next.channel(),
        &[
            "sh",
            "-c",
            r#"cat "$HOME/$1""#,
            "htui-cat",
            &relative.to_string_lossy(),
        ],
    )
    .await;
    assert_eq!(said, "PK\x03\x04 kept", "{}", there.display());
    next.close().await;
}

/// R5: M3's user-namespace check runs before the image is read: a daemon that maps container
/// users to other ids is refused with nothing made.
#[tokio::test]
async fn ssh_docker_a_user_namespaced_daemon_is_refused_before_the_image() {
    for kind in ["rootless", "userns"] {
        let rig = Rig::new();
        rig.docker.user_namespace(kind);
        let host = rig.host().await;

        let error = rig
            .open(&host, &binding(TargetKind::SshDocker, Some(bound_box())))
            .await
            .expect_err("a user-namespaced daemon");

        let dest = SshDest {
            host: HOST.to_owned(),
            user: None,
            port: None,
        };
        assert_eq!(error, ssh_docker_user_namespace(&dest), "{kind}");
        assert_eq!(rig.docker_steps(), strings(&["info"]), "{kind}");
    }
}

#[tokio::test]
async fn ssh_docker_a_root_outside_the_home_is_refused_and_the_container_removed() {
    let rig = Rig::new();
    rig.facts_at("/opt/agents");
    let host = rig.host().await;

    let error = rig
        .open(&host, &binding(TargetKind::SshDocker, Some(bound_box())))
        .await
        .expect_err("a root outside the home");

    assert_eq!(
        error,
        target_install_root_not_kept(IMAGE, Path::new("/opt/agents"))
    );
    let made = rig.run_calls();
    assert_eq!(made.len(), 1, "{made:?}");
    let name = made[0]
        .iter()
        .skip_while(|arg| *arg != "--name")
        .nth(1)
        .cloned()
        .expect("named");
    assert_eq!(rig.docker.status(&name), None);
}

#[tokio::test]
async fn ssh_the_root_is_not_checked_against_the_home() {
    let rig = Rig::new();
    rig.facts_at("/opt/agents");
    let host = rig.host().await;

    let site = rig
        .open(&host, &binding(TargetKind::Ssh, Some(bound_box())))
        .await
        .expect("an ssh root may sit anywhere");

    assert_eq!(site.facts().root, PathBuf::from("/opt/agents"));
    site.close().await;
}

// ---------------------------------------------------------------------------------------------
// The fakes' environment (plan P63)
// ---------------------------------------------------------------------------------------------

/// A wrapper around `program` that sets both install-root variables first, as a test runner
/// with its own data directory would have them.
fn leaking(dir: &Path, program: &Path) -> PathBuf {
    let wrapper = dir.join("leaking");
    write_executable(
        &wrapper,
        format!(
            "#!/bin/sh\nXDG_DATA_HOME=/leak/data HTUI_AGENTS_ROOT=/leak/agents\nexport \
             XDG_DATA_HOME HTUI_AGENTS_ROOT\nexec '{}' \"$@\"\n",
            program.display()
        ),
    );
    wrapper
}

const PRINT_ROOTS: [&str; 4] = [
    "sh",
    "-c",
    r#"printf '[%s][%s]' "$XDG_DATA_HOME" "$HTUI_AGENTS_ROOT""#,
    "htui-env",
];

#[tokio::test]
async fn the_fake_ssh_drops_the_install_root_variables() {
    let rig = Rig::new();
    let cli =
        SshCli::at(leaking(rig.scratch.path(), &rig.ssh.program())).with_control_dir(rig.path("c"));
    let helper = HelperBinary::at(&rig.helper).await.expect("the helper");
    let host = SshHost::new(cli, ids::BOX, "install-server", helper);
    let channel = host
        .channel_for(&binding(TargetKind::Ssh, Some(bound_box())))
        .expect("a channel");

    assert_eq!(say(&channel, &PRINT_ROOTS).await, "[][]");
}

#[tokio::test]
async fn the_fake_docker_drops_the_install_root_variables_from_an_exec() {
    let rig = Rig::new();
    let made = std::process::Command::new(rig.docker.program())
        .args(["run", "-d", "--name", "c", IMAGE])
        .output()
        .expect("the fake docker runs");
    assert!(made.status.success(), "{made:?}");
    let cli = DockerCli::at(leaking(rig.scratch.path(), &rig.docker.program()));
    let channel = DockerChannel::new(cli, "c".to_owned(), HOME_DIR.to_owned());

    assert_eq!(say(&channel, &PRINT_ROOTS).await, "[][]");
}
