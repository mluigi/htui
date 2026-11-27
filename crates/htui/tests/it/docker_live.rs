//! MOD-44 M1 T8: a docker target probed against **real** docker, with this build's `htui` as the
//! helper the probe container runs, the twin of `docker_probe`, which runs it over the fake docker
//! CLI.
//!
//! `#[ignore]` by default: every case needs a docker daemon this box can drive, and pulls its
//! image when it is absent. A box where `docker version` fails **skips** each case with the reason
//! printed. Run them on a host with docker:
//!
//! ```text
//! cargo nextest run --workspace --all-features --run-ignored only -E 'test(/^docker_live::/)'
//! ```
//!
//! Under nextest they share the single-thread `live-docker-ssh` group (`.config/nextest.toml`); under
//! `cargo test` the module's `ONE_AT_A_TIME` lock serialises them.
//!
//! The images, read and never set:
//!
//! - `HTUI_TEST_DOCKER_IMAGE`, a glibc image with `git` whose glibc is at least the one this
//!   build links (by default [`DEFAULT_IMAGE`]: Ubuntu 26.04's 2.43 runs builds made on 26.04 and
//!   older hosts; Debian trixie's 2.41 and bookworm's 2.36 do not);
//! - `HTUI_TEST_DOCKER_MUSL_IMAGE`, a musl image (by default [`DEFAULT_MUSL_IMAGE`]), in which a
//!   glibc build cannot run.
//!
//! Every case uses a target of its own, and a guard removes its probe container and home volume
//! even when the case fails.
//!
//! MOD-44 M2 T11: a run's container made with [`SessionMounts`] binds this box's relay socket at
//! [`RELAY_SOCKET`]. An agent stand-in, carried into it by the session's decorator, starts this
//! build's `htui mcp` from the relayed spec and lists htui's tools through the socket; against a
//! relay of another `RELAY_VERSION` the helper exits 3. A second guard removes the run's
//! container and volume.
#![cfg(all(feature = "testkit", target_os = "linux"))]

use std::collections::BTreeMap;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use chrono::Utc;
use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::container::{DockerHost, HostUser, RELAY_SOCKET, SessionMounts};
use htui_agent::docker::probe::{ProbeRequest, login_hints, probe_target, record_probe};
use htui_agent::docker::{
    HELPER_PATH, LABEL_ROLE, LABEL_TARGET, ROLE_PROBE, RUN_ROOT, helper_cannot_run, home_volume,
    run_name,
};
use htui_agent::launch::ResolvedLaunch;
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxId, BoxProbe, BoxRow, NewChildBox, NewTarget, OsFamily, RunId, StepId, TargetBinding,
    TargetId, TargetKind, TargetStatus, Transport,
};
use htui_core::prompt::render::HostnameLine;
use htui_core::store::{MemStore, StepFence, WorkerStore as _, WriteStore};
use htui_mcp::channel::{HandshakeLine, HandshakeReply};
use htui_mcp::{ENV_ADDR, ENV_TOKEN, McpHost, RELAY_VERSION, Refusal, Token};
use htui_orch::target::docker::relay_source;
use htui_orch::tools::{ToolHost, ToolScope};
use htui_store::Backend;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command as TokioCommand};

/// One case at a time under `cargo test`: the cases share the daemon.
static ONE_AT_A_TIME: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

const HTUI: &str = env!("CARGO_BIN_EXE_htui");

/// The variable naming the glibc image with `git`.
const IMAGE_VAR: &str = "HTUI_TEST_DOCKER_IMAGE";

/// The glibc image when [`IMAGE_VAR`] is unset.
const DEFAULT_IMAGE: &str = "buildpack-deps:resolute-scm";

/// The variable naming the musl image.
const MUSL_IMAGE_VAR: &str = "HTUI_TEST_DOCKER_MUSL_IMAGE";

/// The musl image when [`MUSL_IMAGE_VAR`] is unset: Alpine with `git`.
const DEFAULT_MUSL_IMAGE: &str = "alpine/git";

fn image_from(var: &str, default: &str) -> String {
    std::env::var(var)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| default.to_owned())
}

/// `docker` on `PATH` when `docker version` answers; `None`, with the reason printed, otherwise.
fn docker_or_skip(case: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let Some(program) = std::env::split_paths(&path)
        .map(|dir| dir.join("docker"))
        .find(|candidate| candidate.is_file())
    else {
        eprintln!("{case}: skipped: no `docker` on PATH");
        return None;
    };
    match Command::new(&program)
        .arg("version")
        .stdin(Stdio::null())
        .output()
    {
        Ok(out) if out.status.success() => Some(program),
        Ok(out) => {
            eprintln!(
                "{case}: skipped: `docker version` failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
            None
        }
        Err(err) => {
            eprintln!("{case}: skipped: `docker version` did not run: {err}");
            None
        }
    }
}

/// The ids of `target`'s probe containers, found by their labels: each probe names its container
/// apart (`htui-probe-<id>-<suffix>`, MOD-44 M3 R1 S-M2), so no fixed name finds it.
fn probe_containers(program: &Path, target: TargetId) -> Vec<String> {
    let Ok(out) = Command::new(program)
        .args([
            "ps",
            "-aq",
            "--filter",
            &format!("label={LABEL_ROLE}={ROLE_PROBE}"),
            "--filter",
            &format!("label={LABEL_TARGET}={target}"),
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

/// Whether docker has a container `name`.
fn has_container(program: &Path, name: &str) -> bool {
    Command::new(program)
        .args(["container", "inspect", name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// A probed host, a docker target on `image` with a child box under it, and the demo registry's
/// agents. Dropping it removes its probe containers and the home volume.
struct Rig {
    scratch: tempfile::TempDir,
    program: PathBuf,
    image: String,
    store: MemStore,
    target: TargetId,
    child: BoxId,
    host_row: BoxRow,
    binding: TargetBinding,
}

impl Rig {
    async fn new(program: PathBuf, image: String) -> Self {
        let scratch = tempfile::tempdir().expect("scratch");
        let store = MemStore::demo();
        store
            .record_box_probe(&BoxProbe {
                box_id: ids::BOX,
                os_version: "host".to_owned(),
                cpu: "host".to_owned(),
                ram_mb: None,
                gpu_present: false,
                gpu_vendor: None,
                tools: Vec::new(),
                probed_tags: vec!["docker".to_owned()],
                htui_version: "0.0.0".to_owned(),
                spec_digest: "cd".repeat(32),
                probed_at: Utc::now(),
            })
            .await
            .expect("the host is probed");
        let target = store
            .create_target(NewTarget {
                id: TargetId::new(),
                name: "live image".to_owned(),
                kind: TargetKind::Docker,
                locator: json!({ "image": image }),
            })
            .await
            .expect("the target is created");
        let child = BoxId::new();
        let attached = store
            .attach_child_box(NewChildBox {
                id: child,
                parent: ids::BOX,
                hostname: "live image box".to_owned(),
                target: target.id,
            })
            .await
            .expect("the child is attached");
        let host_row = store
            .boxes()
            .await
            .expect("boxes")
            .into_iter()
            .find(|record| record.row.id == ids::BOX)
            .expect("the host")
            .row;
        let binding = TargetBinding {
            target: attached.target,
            bound: Some(attached.child),
            host: Some(host_row.clone()),
        };
        Self {
            scratch,
            program,
            image,
            store,
            target: target.id,
            child,
            host_row,
            binding,
        }
    }

    /// This box's docker, with the real `htui` as the helper.
    fn host(&self) -> DockerHost {
        DockerHost::new(
            DockerCli::at(&self.program),
            ids::BOX,
            self.store.server_id(),
            HostUser::current().expect("linux"),
            PathBuf::from(HTUI),
        )
    }

    async fn agents(&self) -> Vec<htui_core::model::Agent> {
        self.store
            .agents()
            .await
            .expect("the demo registry")
            .into_iter()
            .map(|summary| summary.agent)
            .collect()
    }

    fn request(&self, agents: Vec<htui_core::model::Agent>) -> ProbeRequest<'_> {
        ProbeRequest {
            binding: &self.binding,
            spec_overlay: None,
            agents,
            existing: Vec::new(),
            scratch: self.scratch.path().join("probe"),
            now: Utc::now(),
        }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let mut calls: Vec<Vec<String>> = probe_containers(&self.program, self.target)
            .into_iter()
            .map(|id| vec!["rm".into(), "-f".into(), id])
            .collect();
        calls.push(vec![
            "volume".into(),
            "rm".into(),
            "-f".into(),
            home_volume(self.target),
        ]);
        for args in calls {
            let _ = Command::new(&self.program)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

/// A glibc image with `git` probes, through this build's `htui child-probe` inside it, to a linux
/// child box that has `git`; the target reads ready; the probe container is gone.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn a_glibc_image_with_git_probes_to_a_linux_child_box() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(program) = docker_or_skip("a_glibc_image_with_git_probes_to_a_linux_child_box") else {
        return;
    };
    let rig = Rig::new(program, image_from(IMAGE_VAR, DEFAULT_IMAGE)).await;
    let host = rig.host();
    let agents = rig.agents().await;

    let outcome = probe_target(&host, &rig.request(agents.clone())).await;
    let probe = outcome.as_ref().expect("the probe succeeds");
    let digest = probe
        .image_digest
        .as_deref()
        .expect("a docker probe names its image");
    assert!(
        digest.starts_with("sha256:") && digest.len() == 71,
        "{digest}"
    );
    assert_eq!(probe.report.os_family, OsFamily::Linux);
    assert!(probe_containers(&rig.program, rig.target).is_empty());

    let summary = record_probe(
        &rig.store,
        host.box_id(),
        &rig.binding,
        &outcome,
        Utc::now(),
        |rows| login_hints(&host, &rig.binding, rows, &agents),
    )
    .await
    .expect("recorded");
    assert_eq!(summary.target.image_digest.as_deref(), Some(digest));
    assert_eq!(summary.target.probe_error, None);
    let record = rig
        .store
        .boxes()
        .await
        .expect("boxes")
        .into_iter()
        .find(|record| record.row.id == rig.child)
        .expect("the child is listed");
    assert_eq!(record.row.os_family, Some(OsFamily::Linux));
    assert_eq!(record.row.arch, std::env::consts::ARCH);
    assert!(
        record.tools.iter().any(|tool| tool.name == "git"),
        "{:?}",
        record.tools
    );
    assert_eq!(
        summary.target.status_with(
            &[TargetKind::Docker],
            Some(&record.row),
            Some(&rig.host_row)
        ),
        TargetStatus::Ready
    );
}

/// A musl image cannot run this glibc build: the probe fails with `helper_cannot_run`, naming
/// the image, and leaves no probe container.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn a_musl_image_fails_with_helper_cannot_run() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(program) = docker_or_skip("a_musl_image_fails_with_helper_cannot_run") else {
        return;
    };
    let rig = Rig::new(program, image_from(MUSL_IMAGE_VAR, DEFAULT_MUSL_IMAGE)).await;
    let host = rig.host();
    let agents = rig.agents().await;

    let err = probe_target(&host, &rig.request(agents))
        .await
        .expect_err("a glibc helper does not run on musl");
    // The sentence around the helper's own last line, which differs between shells and loaders.
    let shape = helper_cannot_run(&rig.image, "\u{0}");
    let (head, tail) = shape.split_once('\u{0}').expect("the line's place");
    assert!(
        err.starts_with(head) && err.ends_with(tail) && err.len() > shape.len() - 1,
        "{err}"
    );
    assert!(probe_containers(&rig.program, rig.target).is_empty());
}

// -- MOD-44 M2 T11: an agent in the container reaches this box's relay -------------------------

/// The budget of one exchange with `htui mcp` in the container, and of its exit.
const RELAY_BUDGET: Duration = Duration::from_secs(60);

/// A scope for the relay's one session (`mcp_stdio`'s).
fn scope() -> ToolScope {
    ToolScope {
        run_id: RunId::new(),
        step_id: StepId::new(),
        project_id: ids::PROJECT_HTUI,
        workspace_id: None,
        item_id: None,
        box_id: ids::BOX,
        work_box_id: ids::BOX,
        user: ids::USER,
        fence: StepFence::Unleased,
        output_kind: None,
        hostname: HostnameLine::Omitted,
        command_queue: false,
        cwd: std::env::temp_dir(),
        extra_dirs: Vec::new(),
        transport: Transport::Acp,
        toolbox_writes: false,
        coordinator: None,
    }
}

/// Removes a run's container and its volume, even when the case fails. Declared after the
/// [`Rig`], so it is dropped first: the container holds the home volume the rig removes.
struct RunGuard {
    program: PathBuf,
    run: RunId,
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        let name = run_name(self.run);
        for args in [
            &["rm", "-f", name.as_str()][..],
            &["volume", "rm", "-f", name.as_str()],
        ] {
            let _ = Command::new(&self.program)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

impl Rig {
    /// The target probed into the live image through this build's `htui`, and recorded: its
    /// binding, which now carries the image's digest.
    async fn probed_binding(&self, host: &DockerHost) -> TargetBinding {
        let agents = self.agents().await;
        let outcome = probe_target(host, &self.request(agents.clone())).await;
        record_probe(
            &self.store,
            host.box_id(),
            &self.binding,
            &outcome,
            Utc::now(),
            |rows| login_hints(host, &self.binding, rows, &agents),
        )
        .await
        .expect("recorded");
        outcome.expect("the probe succeeds");
        self.store
            .target_binding(self.target)
            .await
            .expect("MemStore never fails a read")
            .expect("the target is there")
    }
}

/// `launch`, carried into `run`'s container by its session's decorator (MOD-44 P21) at
/// [`RUN_ROOT`], spawned on this box as an adapter would: the client's values in its environment,
/// htui's own names never.
fn spawn_in(host: &DockerHost, run: RunId, launch: &ResolvedLaunch) -> (Child, Vec<String>) {
    let session = host.session(run).expect("a host with sessions");
    let wrapped = session
        .decorator
        .wrap(launch, Path::new(RUN_ROOT), true)
        .expect("the launch is carried into the container");
    let mut command = TokioCommand::new(&wrapped.local.command);
    command
        .args(&wrapped.local.args)
        .envs(&wrapped.local.env)
        .current_dir(&wrapped.local_cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for name in htui_core::secret::HTUI_OWN_ENV {
        command.env_remove(name);
    }
    let child = command.spawn().expect("the docker client spawns");
    (child, wrapped.local.args)
}

/// One request in, its response out, within [`RELAY_BUDGET`].
async fn exchange(
    child: &mut Child,
    stdout: &mut Lines<BufReader<ChildStdout>>,
    request: Value,
) -> Value {
    let stdin = child.stdin.as_mut().expect("stdin is piped");
    stdin
        .write_all(format!("{request}\n").as_bytes())
        .await
        .expect("write");
    stdin.flush().await.expect("flush");
    let line = tokio::time::timeout(RELAY_BUDGET, stdout.next_line())
        .await
        .expect("an answer in time")
        .expect("read")
        .expect("a line before EOF");
    let answer: Value = serde_json::from_str(&line).expect("a JSON line");
    assert_eq!(answer["id"], request["id"], "{answer}");
    answer
}

/// Closes stdin and waits for the client: its exit status and its whole stderr.
async fn finish(mut child: Child) -> (ExitStatus, String) {
    drop(child.stdin.take());
    let output = tokio::time::timeout(RELAY_BUDGET, child.wait_with_output())
        .await
        .expect("the client exits in time")
        .expect("wait");
    (
        output.status,
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// MOD-44 P24: an agent stand-in in a run's container starts `/opt/htui/bin/htui mcp` from the
/// relayed spec, through the session's decorator, and lists htui's tools over
/// `/opt/htui/mcp.sock`, this box's listener socket bound into the container. The token rides in
/// the client's environment, never on its argv.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn an_agent_in_the_container_lists_the_tools_through_the_relay() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(program) =
        docker_or_skip("an_agent_in_the_container_lists_the_tools_through_the_relay")
    else {
        return;
    };
    let rig = Rig::new(program, image_from(IMAGE_VAR, DEFAULT_IMAGE)).await;
    let tools = Arc::new(
        McpHost::new(Backend::memory(MemStore::demo()))
            .expect("a host")
            .with_binary(PathBuf::from(HTUI)),
    );
    let host = rig.host().with_sessions(SessionMounts {
        relay: Some(relay_source(Arc::clone(&tools) as Arc<dyn ToolHost>)),
        run_dirs: rig.scratch.path().join("sessions"),
    });
    let binding = rig.probed_binding(&host).await;
    let run = RunId::new();
    let _guard = RunGuard {
        program: rig.program.clone(),
        run,
    };
    host.ensure_run(&binding, run)
        .await
        .expect("the run's container is made");
    let session = host.session(run).expect("a host with sessions");
    let relay = session.relay.expect("the relay is mounted");
    assert_eq!(
        (relay.binary.as_str(), relay.address.as_str()),
        (HELPER_PATH, RELAY_SOCKET)
    );

    let lease = tools.open(scope()).expect("a lease");
    let spec = tools.relayed(&lease.spec, &relay.binary, &relay.address);
    assert_eq!(spec.command, HELPER_PATH);
    assert_eq!(spec.args, ["mcp"]);
    assert_eq!(
        spec.env.get(ENV_ADDR).map(String::as_str),
        Some(RELAY_SOCKET)
    );
    let token = spec.env[ENV_TOKEN].clone();
    assert_eq!(token, lease.spec.env[ENV_TOKEN], "the token is the lease's");

    let launch = ResolvedLaunch {
        command: spec.command.clone(),
        args: spec.args.clone(),
        env: spec.env.clone(),
        env_remove: Vec::new(),
    };
    let (mut child, argv) = spawn_in(&host, run, &launch);
    assert!(
        argv.iter().all(|arg| !arg.contains(&token)),
        "the token is never an argument: {argv:?}"
    );
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout is piped")).lines();
    let init = exchange(
        &mut child,
        &mut stdout,
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
               "params": {"protocolVersion": "2025-11-25", "capabilities": {},
                          "clientInfo": {"name": "docker_live"}}}),
    )
    .await;
    assert_eq!(init["result"]["serverInfo"]["name"], "htui", "{init}");
    let list = exchange(
        &mut child,
        &mut stdout,
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    )
    .await;
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("{list}"))
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(names.contains(&"box_profile"), "{names:?}");
    drop(stdout);
    let (status, stderr) = finish(child).await;
    assert_eq!(status.code(), Some(0), "{status}; stderr: {stderr}");

    drop(lease);
    host.remove_run(run).await.expect("the run is removed");
    assert!(!has_container(&rig.program, &run_name(run)));
}

/// MOD-11 B-12 across the mount: a relay on this box whose `RELAY_VERSION` is not the helper's
/// refuses the handshake, and `htui mcp` in the container exits 3 with the reason on stderr. The
/// relay is a stand-in that answers the version refusal an older or newer htui would.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn a_mismatched_relay_version_exits_3_in_the_container() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(program) = docker_or_skip("a_mismatched_relay_version_exits_3_in_the_container")
    else {
        return;
    };
    let rig = Rig::new(program, image_from(IMAGE_VAR, DEFAULT_IMAGE)).await;
    let socket_dir = rig.scratch.path().join("relay");
    std::fs::create_dir_all(&socket_dir).expect("a directory");
    let socket = socket_dir.join("s");
    let listener = UnixListener::bind(&socket).expect("the stand-in relay binds");
    let other = "0.0.0+relay.0".to_owned();
    let answer = other.clone();
    let stand_in = std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("the helper connects");
        let mut reader = std::io::BufReader::new(stream.try_clone().expect("a second handle"));
        let mut line = String::new();
        std::io::BufRead::read_line(&mut reader, &mut line).expect("the handshake line");
        let hello: HandshakeLine = serde_json::from_str(&line).expect("a handshake");
        let reply = HandshakeReply {
            ok: false,
            reason: Some(
                Refusal::Version {
                    host: answer,
                    relay: hello.version.clone(),
                }
                .to_string(),
            ),
        };
        let mut bytes = serde_json::to_vec(&reply).expect("the reply serialises");
        bytes.push(b'\n');
        std::io::Write::write_all(&mut &stream, &bytes).expect("the reply is written");
        hello
    });
    let path = socket.to_string_lossy().into_owned();
    let host = rig.host().with_sessions(SessionMounts {
        relay: Some(Arc::new(move || Ok(Some(path.clone())))),
        run_dirs: rig.scratch.path().join("sessions"),
    });
    let binding = rig.probed_binding(&host).await;
    let run = RunId::new();
    let _guard = RunGuard {
        program: rig.program.clone(),
        run,
    };
    host.ensure_run(&binding, run)
        .await
        .expect("the run's container is made");

    let token = Token::mint();
    let launch = ResolvedLaunch {
        command: HELPER_PATH.to_owned(),
        args: vec!["mcp".to_owned()],
        env: BTreeMap::from([
            (ENV_ADDR.to_owned(), RELAY_SOCKET.to_owned()),
            (ENV_TOKEN.to_owned(), token.as_str().to_owned()),
        ]),
        env_remove: Vec::new(),
    };
    let (child, _) = spawn_in(&host, run, &launch);
    let (status, stderr) = finish(child).await;
    assert_eq!(status.code(), Some(3), "{status}; stderr: {stderr}");
    assert!(stderr.contains("version mismatch"), "{stderr}");
    assert!(
        stderr.contains(&other),
        "the host's version is named: {stderr}"
    );
    assert!(
        !stderr.contains(token.as_str()),
        "stderr never names the token"
    );
    let hello = stand_in.join().expect("the stand-in relay answered");
    assert_eq!(hello.version, RELAY_VERSION, "the helper is this build");
    assert_eq!(hello.token, token.as_str());

    host.remove_run(run).await.expect("the run is removed");
}

/// MOD-44 M3 P39 from the TUI: `StoreRequest::ProbeTarget` through the shell and the agent
/// runtime probes a glibc image with `git` to ready, and the status line says so.
///
/// The runtime mounts this process's own executable as the helper (`DockerHost::on_this_box`),
/// which under `cargo test` is the test binary; the docker the runtime drives is a wrapper that
/// swaps that bind's source for this build's `htui`, then runs the real CLI.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn tui_probe_of_a_real_image_is_ready() {
    use htui::agent_worker::AgentRuntime;
    use htui::app::Action;
    use htui::store_worker::StoreRequest;
    use htui::testkit::Harness;
    use htui_agent::registry::DriverFactory;

    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(program) = docker_or_skip("tui_probe_of_a_real_image_is_ready") else {
        return;
    };
    let image = image_from(IMAGE_VAR, DEFAULT_IMAGE);
    // The harness awaits a probe for 30 s at most, so a pull happens here, before it.
    let present = Command::new(&program)
        .args(["image", "inspect", image.as_str()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !present {
        let pulled = Command::new(&program)
            .args(["pull", image.as_str()])
            .stdin(Stdio::null())
            .status()
            .expect("docker pull runs");
        assert!(pulled.success(), "docker pull {image}: {pulled}");
    }
    let rig = Rig::new(program, image).await;
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .expect("this test's executable");
    let wrapper = rig.scratch.path().join("docker");
    crate::write_executable::write_executable(
        &wrapper,
        format!(
            "#!/bin/sh\nfor arg in \"$@\"; do\n  shift\n  case $arg in\n    *'src={exe}'*) \
             arg=$(printf '%s\\n' \"$arg\" | sed 's|src={exe}|src={HTUI}|') ;;\n  esac\n  set -- \
             \"$@\" \"$arg\"\ndone\nexec '{docker}' \"$@\"\n",
            exe = exe.display(),
            docker = rig.program.display()
        ),
    );

    let mut harness = Harness::over(rig.store.clone())
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()))
        .with_docker_cli(DockerCli::at(&wrapper));
    harness.drive().await;
    harness
        .app()
        .update(Action::Store(StoreRequest::ProbeTarget(rig.target)));
    harness.drive_to_end().await;

    let status = harness.app().status.clone().unwrap_or_default();
    assert!(
        status.starts_with("target live image probed: ready"),
        "{status:?}"
    );
    let target = htui_core::store::ReadStore::target(&rig.store, rig.target)
        .await
        .expect("the target");
    assert_eq!(target.probe_error, None);
    assert!(
        target
            .image_digest
            .as_deref()
            .is_some_and(|digest| digest.starts_with("sha256:")),
        "{:?}",
        target.image_digest
    );
    let record = rig
        .store
        .boxes()
        .await
        .expect("boxes")
        .into_iter()
        .find(|record| record.row.id == rig.child)
        .expect("the child is listed");
    assert_eq!(record.row.os_family, Some(OsFamily::Linux));
    assert!(
        record.tools.iter().any(|tool| tool.name == "git"),
        "{:?}",
        record.tools
    );
    assert!(probe_containers(&rig.program, rig.target).is_empty());
}
