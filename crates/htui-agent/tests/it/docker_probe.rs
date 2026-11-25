//! MOD-44 M1 T5: the probe of a docker target from this box (`htui_agent::docker::probe`), driven
//! over the fake docker CLI with a `helper` script standing in for this box's `htui`.
//!
//! The helper answers `--version` and prints a canned `ChildProbeReport` (built with serde here)
//! for `child-probe`, after copying the input it was given beside the fake. Every case pins the
//! docker calls the probe makes, and that the last of them removes the probe container.
#![cfg(all(feature = "test-support", target_os = "linux"))]

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use htui_agent::box_probe::child::{
    CHILD_PROBE_PROTOCOL, ChildAgentOutcome, ChildProbeInput, ChildProbeReport,
};
use htui_agent::docker::channel::EXEC_WRAPPER;
use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::container::{DockerHost, HostUser, login_command};
use htui_agent::docker::probe::{
    ChildProbe, PROBE_OUTPUT_CAP, PROBE_TIMEOUT, ProbeRequest, login_hints, login_hints_for,
    probe_target, probe_target_within, record_probe,
};
use htui_agent::docker::testkit::FakeDocker;
use htui_agent::docker::{
    helper_cannot_run, home_volume, image_lacks_git, probe_name, probe_output_unreadable,
};
use htui_core::fixtures::ids;
use htui_core::model::{
    Agent, AgentBox, AgentId, Billing, BoxId, BoxProbe, BoxRow, NewChildBox, NewTarget, OsFamily,
    ProbedTool, TargetBinding, TargetId, TargetKind, TargetStatus, Transport,
};
use htui_core::store::{MemStore, WriteStore};
use serde_json::json;

const IMAGE: &str = "example/dev:1";
const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const USER: HostUser = HostUser {
    uid: 1000,
    gid: 1001,
};

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 19, 9, 30, 0)
        .single()
        .expect("a valid instant")
}

fn agent(name: &str) -> Agent {
    Agent {
        id: AgentId::new(),
        name: name.to_owned(),
        transport: Transport::Acp,
        launch: json!({ "command": "x", "args": [], "env": {} }),
        models: Vec::new(),
        default_model: None,
        billing: Billing::Subscription,
        enabled: true,
        settings: json!({}),
        created_at: now(),
        updated_at: now(),
    }
}

/// A row the child would report for `agent` on `child`, its snapshot's status `status`.
fn row(agent: &Agent, child: BoxId, status: &str) -> AgentBox {
    AgentBox {
        agent_id: agent.id,
        box_id: child,
        enabled: status == "ready",
        version: Some("1.2.3".to_owned()),
        path: Some("/usr/local/bin/x".to_owned()),
        probed_at: Some(now()),
        quota: None,
        quota_at: None,
        updated_at: now(),
        probe: Some(json!({ "status": status })),
    }
}

fn tool(name: &str) -> ProbedTool {
    ProbedTool {
        name: name.to_owned(),
        version: "2.0".to_owned(),
        path: format!("/usr/bin/{name}"),
    }
}

fn report(child: BoxId, tools: &[&str], agents: Vec<ChildAgentOutcome>) -> ChildProbeReport {
    ChildProbeReport {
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
            tools: tools.iter().map(|name| tool(name)).collect(),
            probed_tags: vec!["git".to_owned()],
            htui_version: "9.9.9".to_owned(),
            spec_digest: "ab".repeat(32),
            probed_at: now(),
        },
        agents,
    }
}

/// A store with a `docker` target on `IMAGE` bound to a child of the fixture box, which carries
/// the `docker` tag; and that target's binding.
struct Bound {
    store: MemStore,
    binding: TargetBinding,
}

impl Bound {
    async fn new() -> Self {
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
                htui_version: "9.9.9".to_owned(),
                spec_digest: "cd".repeat(32),
                probed_at: now(),
            })
            .await
            .expect("the host is probed");
        let target = store
            .create_target(NewTarget {
                id: TargetId::new(),
                name: "dev image".to_owned(),
                kind: TargetKind::Docker,
                locator: json!({ "image": IMAGE }),
            })
            .await
            .expect("the target is created");
        let child = BoxId::new();
        let attached = store
            .attach_child_box(NewChildBox {
                id: child,
                parent: ids::BOX,
                hostname: "dev image box".to_owned(),
                target: target.id,
            })
            .await
            .expect("the child is attached");
        let binding = TargetBinding {
            target: attached.target,
            bound: Some(attached.child),
            host: Some(box_row(&store, ids::BOX).await),
        };
        Self { store, binding }
    }

    fn child(&self) -> BoxId {
        self.binding.target.box_id.expect("bound")
    }

    fn target(&self) -> TargetId {
        self.binding.target.id
    }
}

async fn box_row(store: &MemStore, id: BoxId) -> BoxRow {
    store
        .boxes()
        .await
        .expect("boxes")
        .into_iter()
        .find(|record| record.row.id == id)
        .expect("the box is listed")
        .row
}

/// A fake docker with `IMAGE` present, a helper, and a host on the fixture box over it.
struct Rig {
    scratch: tempfile::TempDir,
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
            scratch,
            fake,
            helper,
        }
    }

    fn host(&self) -> DockerHost {
        DockerHost::new(
            DockerCli::at(self.fake.program()),
            ids::BOX,
            "probe-server",
            USER,
            self.helper.clone(),
        )
    }

    fn input_copy(&self) -> PathBuf {
        self.scratch.path().join("input.json")
    }

    /// A helper that answers `--version` and prints `stdout` for `child-probe`, keeping its input.
    fn helper_printing(&self, stdout: &str) {
        let out = self.scratch.path().join("report.out");
        std::fs::write(&out, stdout).expect("write the canned output");
        self.fake.helper(&format!(
            "#!/bin/sh\ncase $1 in\n  --version) echo 'htui 9.9.9' ;;\n  child-probe) cat >'{}'; \
             cat '{}' ;;\n  *) exit 2 ;;\nesac\n",
            self.input_copy().display(),
            out.display()
        ));
    }

    fn helper_reporting(&self, report: &ChildProbeReport) {
        self.helper_printing(&serde_json::to_string(report).expect("the report serialises"));
    }

    fn request<'a>(&self, bound: &'a Bound, agents: Vec<Agent>) -> ProbeRequest<'a> {
        ProbeRequest {
            binding: &bound.binding,
            spec_overlay: None,
            agents,
            existing: Vec::new(),
            scratch: self.scratch.path().join("probe"),
            now: now(),
        }
    }

    fn last_call(&self) -> Vec<String> {
        let call = self.fake.calls().last().cloned().expect("a call was made");
        unnonced(&call)
    }
}

/// What a probe container's random suffix reads as in a pinned argv (MOD-44 R1 S-M2).
const NONCE: &str = "<nonce>";

/// `call` with every probe container name's random suffix replaced by [`NONCE`]: a name is
/// `htui-probe-<target>-<hex>`.
fn unnonced(call: &[String]) -> Vec<String> {
    call.iter()
        .map(|arg| {
            arg.strip_prefix("htui-probe-")
                .and_then(|rest| rest.split_at_checked(36))
                .and_then(|(target, tail)| Some((target, tail.strip_prefix('-')?)))
                .filter(|(_, nonce)| {
                    !nonce.is_empty() && nonce.bytes().all(|b| b.is_ascii_hexdigit())
                })
                .map_or_else(
                    || arg.clone(),
                    |(target, _)| format!("htui-probe-{target}-{NONCE}"),
                )
        })
        .collect()
}

/// `target`'s probe container as [`unnonced`] writes it.
fn probe_of(target: TargetId) -> String {
    format!("{}-{NONCE}", probe_name(target))
}

/// The name the probe's `run -d --name <name>` gave its container, as docker saw it.
fn created_name(fake: &FakeDocker) -> String {
    fake.calls()
        .iter()
        .find(|call| call.first().map(String::as_str) == Some("run"))
        .and_then(|call| {
            let at = call.iter().position(|arg| arg == "--name")?;
            call.get(at + 1).cloned()
        })
        .expect("the probe created its container")
}

fn rm_probe(target: TargetId) -> Vec<String> {
    strings(&["rm", "-f", &probe_of(target)])
}

/// The `run -d` argv of P3 for `target`'s probe container on the fixture box.
fn pinned_create(target: TargetId, helper: &Path) -> Vec<String> {
    let name = probe_of(target);
    let home = home_volume(target);
    strings(&[
        "run",
        "-d",
        "--name",
        &name,
        "--label",
        &format!("htui.box={}", ids::BOX),
        "--label",
        "htui.role=probe",
        "--label",
        &format!("htui.target={target}"),
        "--init",
        "--pull",
        "never",
        "--user",
        "1000:1001",
        "-e",
        "HOME=/home/htui",
        "--workdir",
        "/home/htui",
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
    ])
}

/// A channel exec's argv with its random token replaced by `<token>` and the probe container's
/// suffix by [`NONCE`].
fn untokened(call: &[String]) -> Vec<String> {
    let mut call = unnonced(call);
    if let Some(at) = call.iter().position(|arg| arg == "htui-exec")
        && let Some(token) = call.get_mut(at + 1)
    {
        "<token>".clone_into(token);
    }
    call
}

fn helper_exec(stdin: bool, target: TargetId, verb: &str) -> Vec<String> {
    let mut argv = strings(&["exec"]);
    if stdin {
        argv.push("-i".to_owned());
    }
    argv.extend(strings(&[
        "-w",
        "/home/htui",
        &probe_of(target),
        "sh",
        "-c",
        EXEC_WRAPPER,
        "htui-exec",
        "<token>",
        "/opt/htui/bin/htui",
        verb,
    ]));
    argv
}

fn the_sequence(rig: &Rig, target: TargetId, inspect_again: bool) -> Vec<Vec<String>> {
    let inspect = strings(&["image", "inspect", "--format", "{{.Id}}", IMAGE]);
    let mut want = vec![inspect.clone()];
    if inspect_again {
        want.extend([strings(&["pull", IMAGE]), inspect]);
    }
    want.extend([
        strings(&[
            "volume",
            "create",
            "--label",
            &format!("htui.box={}", ids::BOX),
            "--label",
            "htui.role=home",
            "--label",
            &format!("htui.target={target}"),
            &home_volume(target),
        ]),
        pinned_create(target, &rig.helper),
        strings(&[
            "exec",
            "-u",
            "0:0",
            &probe_of(target),
            "chown",
            "1000:1001",
            "/home/htui",
        ]),
        helper_exec(false, target, "--version"),
        helper_exec(true, target, "child-probe"),
        rm_probe(target),
    ]);
    want
}

#[test]
fn the_limits_are_the_plans() {
    assert_eq!(PROBE_TIMEOUT, Duration::from_secs(300));
    assert_eq!(PROBE_OUTPUT_CAP, 4 * 1024 * 1024);
}

#[tokio::test]
async fn a_probe_issues_the_pinned_sequence_and_answers_the_report() {
    let rig = Rig::new();
    let bound = Bound::new().await;
    let ready = agent("first");
    let want = report(
        bound.child(),
        &["bash", "git"],
        vec![ChildAgentOutcome::Row(row(&ready, bound.child(), "ready"))],
    );
    rig.helper_reporting(&want);

    let probe = probe_target(&rig.host(), &rig.request(&bound, vec![ready.clone()]))
        .await
        .expect("the probe succeeds");

    assert_eq!(
        probe,
        ChildProbe {
            image_digest: Some(DIGEST.to_owned()),
            report: want,
        }
    );
    let calls: Vec<_> = rig.fake.calls().iter().map(|c| untokened(c)).collect();
    assert_eq!(calls, the_sequence(&rig, bound.target(), false));

    let input: ChildProbeInput = serde_json::from_slice(
        &std::fs::read(rig.input_copy()).expect("the helper kept its input"),
    )
    .expect("the input parses");
    assert_eq!(
        input,
        ChildProbeInput {
            protocol: CHILD_PROBE_PROTOCOL,
            box_id: bound.child(),
            spec_overlay: None,
            agents: vec![ready],
            existing: Vec::new(),
            now: now(),
        }
    );
    assert_eq!(rig.fake.status(&created_name(&rig.fake)), None);
    let scratch: Vec<_> = std::fs::read_dir(rig.scratch.path().join("probe"))
        .map(|dir| dir.filter_map(Result::ok).collect())
        .unwrap_or_default();
    assert!(
        scratch.is_empty(),
        "the scratch files are removed: {scratch:?}"
    );
}

/// MOD-44 R1 S-M2: each probe names its container `htui-probe-<target>-<hex>` with a suffix of
/// its own and uses that one name throughout, so two processes probing one target never remove
/// each other's container; nothing is removed before the create.
#[tokio::test]
async fn each_probe_names_its_container_apart() {
    let bound = Bound::new().await;
    let mut names = Vec::new();
    for _ in 0..2 {
        let rig = Rig::new();
        rig.helper_reporting(&report(bound.child(), &["git"], Vec::new()));
        probe_target(&rig.host(), &rig.request(&bound, Vec::new()))
            .await
            .expect("the probe succeeds");
        let name = created_name(&rig.fake);
        let nonce = name
            .strip_prefix(&format!("{}-", probe_name(bound.target())))
            .unwrap_or_else(|| panic!("named for its target: {name}"));
        assert!(
            nonce.len() >= 8 && nonce.bytes().all(|b| b.is_ascii_hexdigit()),
            "a random hex suffix: {name}"
        );
        let named: Vec<String> = rig
            .fake
            .calls()
            .into_iter()
            .flatten()
            .filter(|arg| arg.starts_with("htui-probe-"))
            .collect();
        assert!(named.iter().all(|arg| *arg == name), "one name: {named:?}");
        let calls = rig.fake.calls();
        let create = calls
            .iter()
            .position(|call| call.first().map(String::as_str) == Some("run"))
            .expect("a create");
        assert!(
            !calls[..create]
                .iter()
                .any(|call| call.first().map(String::as_str) == Some("rm")),
            "nothing is removed before the create: {calls:?}"
        );
        names.push(name);
    }
    assert_ne!(names[0], names[1], "two probes, two containers");
}

/// MOD-44 R1 A-L5: the probe's input file, which carries the launch environments' values, is
/// readable by this user only while the probe runs.
#[tokio::test]
async fn the_probes_input_file_is_private() {
    let rig = Rig::new();
    let bound = Bound::new().await;
    let want = report(bound.child(), &["git"], Vec::new());
    let out = rig.scratch.path().join("report.out");
    std::fs::write(
        &out,
        serde_json::to_string(&want).expect("the report serialises"),
    )
    .expect("write the canned output");
    let mode = rig.scratch.path().join("mode");
    rig.fake.helper(&format!(
        "#!/bin/sh\ncase $1 in\n  --version) echo 'htui 9.9.9' ;;\n  child-probe) cat >/dev/null; \
         stat -c %a '{scratch}'/child-probe-*.in.json >'{mode}'; cat '{out}' ;;\n  *) exit 2 ;;\nesac\n",
        scratch = rig.scratch.path().join("probe").display(),
        mode = mode.display(),
        out = out.display()
    ));

    probe_target(&rig.host(), &rig.request(&bound, Vec::new()))
        .await
        .expect("the probe succeeds");
    assert_eq!(
        std::fs::read_to_string(&mode)
            .expect("the helper saw the input")
            .trim(),
        "600"
    );
}

#[tokio::test]
async fn an_absent_image_is_pulled_and_inspected_again() {
    let rig = Rig::new();
    let fake = FakeDocker::new(rig.scratch.path().join("docker2"));
    fake.pullable(IMAGE, DIGEST);
    let host = DockerHost::new(
        DockerCli::at(fake.program()),
        ids::BOX,
        "probe-server",
        USER,
        rig.helper.clone(),
    );
    let bound = Bound::new().await;
    let out = rig.scratch.path().join("report.out");
    std::fs::write(
        &out,
        serde_json::to_string(&report(bound.child(), &["git"], Vec::new())).expect("json"),
    )
    .expect("write");
    fake.helper(&format!(
        "#!/bin/sh\ncase $1 in --version) echo v ;; child-probe) cat >/dev/null; cat '{}' ;; esac\n",
        out.display()
    ));

    let probe = probe_target(&host, &rig.request(&bound, Vec::new()))
        .await
        .expect("the probe succeeds");

    assert_eq!(probe.image_digest.as_deref(), Some(DIGEST));
    let calls: Vec<_> = fake.calls().iter().map(|c| untokened(c)).collect();
    assert_eq!(calls, the_sequence(&rig, bound.target(), true));
}

#[tokio::test]
async fn an_image_that_cannot_be_pulled_fails_and_still_removes() {
    let rig = Rig::new();
    let fake = FakeDocker::new(rig.scratch.path().join("docker2"));
    let host = DockerHost::new(
        DockerCli::at(fake.program()),
        ids::BOX,
        "probe-server",
        USER,
        rig.helper.clone(),
    );
    let bound = Bound::new().await;

    let err = probe_target(&host, &rig.request(&bound, Vec::new()))
        .await
        .expect_err("no image, nothing to pull");

    assert!(err.contains("docker pull failed"), "{err}");
    let last = fake.calls().last().map(|call| unnonced(call));
    assert_eq!(last, Some(rm_probe(bound.target())));
}

#[tokio::test]
async fn a_helper_that_cannot_run_names_the_image_and_its_line() {
    let rig = Rig::new();
    let bound = Bound::new().await;
    rig.fake.helper(
        "#!/bin/sh\necho 'starting' >&2\necho 'htui: error while loading shared libraries: \
         libc.so.6: cannot open shared object file' >&2\nexit 127\n",
    );

    let err = probe_target(&rig.host(), &rig.request(&bound, Vec::new()))
        .await
        .expect_err("the helper does not run");

    assert_eq!(
        err,
        helper_cannot_run(
            IMAGE,
            "htui: error while loading shared libraries: libc.so.6: cannot open shared object file"
        )
    );
    assert_eq!(rig.last_call(), rm_probe(bound.target()));
}

#[tokio::test]
async fn a_report_without_git_is_refused() {
    let rig = Rig::new();
    let bound = Bound::new().await;
    rig.helper_reporting(&report(bound.child(), &["bash"], Vec::new()));

    let err = probe_target(&rig.host(), &rig.request(&bound, Vec::new()))
        .await
        .expect_err("no git");

    assert_eq!(err, image_lacks_git(IMAGE));
    assert_eq!(rig.last_call(), rm_probe(bound.target()));
}

#[tokio::test]
async fn a_report_of_another_os_is_refused() {
    let rig = Rig::new();
    let bound = Bound::new().await;
    let mut other = report(bound.child(), &["git"], Vec::new());
    other.os_family = OsFamily::Macos;
    rig.helper_reporting(&other);

    let err = probe_target(&rig.host(), &rig.request(&bound, Vec::new()))
        .await
        .expect_err("not linux");

    assert!(err.contains("Linux only"), "{err}");
    assert_eq!(rig.last_call(), rm_probe(bound.target()));
}

#[tokio::test]
async fn unreadable_or_empty_output_is_refused() {
    for (stdout, why) in [
        ("", "it printed nothing"),
        ("{\"protocol\": 1, \"os_family\"", "EOF"),
        ("not json at all\n", "expected"),
    ] {
        let rig = Rig::new();
        let bound = Bound::new().await;
        rig.helper_printing(stdout);

        let err = probe_target(&rig.host(), &rig.request(&bound, Vec::new()))
            .await
            .expect_err("unreadable");

        let prefix = probe_output_unreadable("");
        assert!(err.starts_with(prefix.trim_end()), "{stdout:?}: {err}");
        assert!(err.contains(why), "{stdout:?}: {err}");
        assert_eq!(rig.last_call(), rm_probe(bound.target()), "{stdout:?}");
    }
}

#[tokio::test]
async fn a_failing_child_probe_is_refused_with_its_line() {
    let rig = Rig::new();
    let bound = Bound::new().await;
    rig.fake.helper(
        "#!/bin/sh\ncase $1 in --version) echo v ;; *) echo 'protocol refused' >&2; exit 2 ;; \
         esac\n",
    );

    let err = probe_target(&rig.host(), &rig.request(&bound, Vec::new()))
        .await
        .expect_err("the child refused");

    assert!(err.contains("protocol refused"), "{err}");
    assert_eq!(rig.last_call(), rm_probe(bound.target()));
}

#[tokio::test]
async fn a_timeout_still_removes_the_probe_container() {
    let rig = Rig::new();
    let bound = Bound::new().await;
    rig.fake
        .helper("#!/bin/sh\ncase $1 in --version) echo v ;; *) cat >/dev/null; sleep 30 ;; esac\n");

    let started = std::time::Instant::now();
    let err = probe_target_within(
        &rig.host(),
        &rig.request(&bound, Vec::new()),
        Duration::from_secs(1),
    )
    .await
    .expect_err("past the deadline");

    assert!(err.contains("timed out"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(rig.last_call(), rm_probe(bound.target()));
    assert_eq!(rig.fake.status(&created_name(&rig.fake)), None);
}

#[tokio::test]
async fn a_failed_create_still_removes() {
    let rig = Rig::new();
    let bound = Bound::new().await;
    rig.helper_reporting(&report(bound.child(), &["git"], Vec::new()));
    rig.fake
        .fail_next("run", 125, "docker: Error response from daemon: boom.\n");

    let err = probe_target(&rig.host(), &rig.request(&bound, Vec::new()))
        .await
        .expect_err("run -d failed");

    assert!(err.contains("boom"), "{err}");
    assert_eq!(rig.last_call(), rm_probe(bound.target()));
}

#[tokio::test]
async fn an_unbound_target_is_refused_before_any_call() {
    let rig = Rig::new();
    let mut bound = Bound::new().await;
    bound.binding.target.box_id = None;

    let err = probe_target(&rig.host(), &rig.request(&bound, Vec::new()))
        .await
        .expect_err("unbound");

    assert_eq!(err, htui_core::model::target_not_bound("dev image"));
    assert!(rig.fake.calls().is_empty());
}

#[tokio::test]
async fn record_probe_writes_the_rows_then_the_target() {
    let rig = Rig::new();
    let bound = Bound::new().await;
    let ready = agent("first");
    let locked = agent("second");
    let kept = agent("third");
    let report = report(
        bound.child(),
        &["bash", "git"],
        vec![
            ChildAgentOutcome::Row(row(&ready, bound.child(), "ready")),
            ChildAgentOutcome::Row(row(&locked, bound.child(), "unauthenticated")),
            ChildAgentOutcome::Kept {
                agent: kept.id,
                reason: "hand-written".to_owned(),
            },
        ],
    );
    let agents = vec![ready.clone(), locked.clone(), kept];
    for agent in &agents {
        bound
            .store
            .upsert_agent(agent, None)
            .await
            .expect("the agent is registered");
    }
    let outcome = Ok(ChildProbe {
        image_digest: Some(DIGEST.to_owned()),
        report,
    });
    let at = now();

    let host = rig.host();
    let summary = record_probe(
        &bound.store,
        host.box_id(),
        &bound.binding,
        &outcome,
        at,
        |rows| login_hints(&host, &bound.binding, rows, &agents),
    )
    .await
    .expect("recorded");

    assert_eq!(summary.agents_written, 2);
    assert_eq!(summary.target.image_digest.as_deref(), Some(DIGEST));
    assert_eq!(summary.target.probed_at, Some(at));
    assert_eq!(summary.target.probe_error, None);
    let child = bound
        .store
        .boxes()
        .await
        .expect("boxes")
        .into_iter()
        .find(|record| record.row.id == bound.child())
        .expect("the child is listed");
    assert_eq!(child.row.os_family, Some(OsFamily::Linux));
    assert_eq!(child.row.arch, "x86_64");
    assert!(child.tools.iter().any(|tool| tool.name == "git"));
    let host = box_row(&bound.store, ids::BOX).await;
    assert_eq!(
        summary
            .target
            .status_with(&[TargetKind::Docker], Some(&child.row), Some(&host)),
        TargetStatus::Ready
    );
    let rows = bound
        .store
        .agent_boxes(bound.child())
        .await
        .expect("agents on the child");
    assert_eq!(rows.len(), 2, "{rows:?}");
    for (agent, status) in [(&ready, "ready"), (&locked, "unauthenticated")] {
        let on_box = rows
            .iter()
            .find(|row| row.agent_id == agent.id)
            .expect("a row on the child box");
        assert_eq!(on_box.probe, Some(json!({ "status": status })));
    }

    assert_eq!(summary.login.len(), 1, "{:?}", summary.login);
    let hint = &summary.login[0];
    assert_eq!(hint.agent, locked.id);
    assert_eq!(hint.agent_name, "second");
    assert_eq!(
        hint.command,
        login_command(&rig.fake.program(), USER, bound.target(), IMAGE)
    );
}

/// MOD-44 M3 T2 (P40): the hints a read derives name the program a person types, `docker`;
/// [`login_hints`] still names the host's own CLI.
#[tokio::test]
async fn login_hints_for_names_the_program_it_is_given() {
    let rig = Rig::new();
    let bound = Bound::new().await;
    let ready = agent("first");
    let locked = agent("second");
    let rows = vec![
        row(&ready, bound.child(), "ready"),
        row(&locked, bound.child(), "unauthenticated"),
    ];
    let agents = vec![ready, locked.clone()];

    let typed = login_hints_for(Path::new("docker"), USER, &bound.binding, &rows, &agents);

    assert_eq!(typed.len(), 1, "{typed:?}");
    assert_eq!(typed[0].agent, locked.id);
    assert_eq!(typed[0].agent_name, "second");
    assert_eq!(
        typed[0].command,
        login_command(Path::new("docker"), USER, bound.target(), IMAGE)
    );
    assert!(
        typed[0].command.starts_with("docker "),
        "{}",
        typed[0].command
    );

    let hosted = login_hints(&rig.host(), &bound.binding, &rows, &agents);
    assert_eq!(hosted.len(), 1, "{hosted:?}");
    assert_eq!(
        hosted[0].command,
        login_command(&rig.fake.program(), USER, bound.target(), IMAGE)
    );
}

#[tokio::test]
async fn record_probe_of_a_failure_sets_the_error_and_writes_no_row() {
    let rig = Rig::new();
    let bound = Bound::new().await;
    let outcome = Err(image_lacks_git(IMAGE));

    let host = rig.host();
    let summary = record_probe(
        &bound.store,
        host.box_id(),
        &bound.binding,
        &outcome,
        now(),
        |rows| login_hints(&host, &bound.binding, rows, &[]),
    )
    .await
    .expect("recorded");

    assert_eq!(summary.agents_written, 0);
    assert!(summary.login.is_empty());
    assert_eq!(
        summary.target.probe_error.as_deref(),
        Some(image_lacks_git(IMAGE).as_str())
    );
    assert_eq!(summary.target.probed_at, Some(now()));
    let child = box_row(&bound.store, bound.child()).await;
    let host = box_row(&bound.store, ids::BOX).await;
    assert_eq!(child.os_family, None, "a failure writes no child probe");
    assert_eq!(
        summary
            .target
            .status_with(&[TargetKind::Docker], Some(&child), Some(&host)),
        TargetStatus::Unreachable
    );
    let rows = bound
        .store
        .agent_boxes(bound.child())
        .await
        .expect("agents on the child");
    assert!(rows.is_empty(), "{rows:?}");
}
