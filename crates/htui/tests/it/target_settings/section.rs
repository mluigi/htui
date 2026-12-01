//! The `section` module of `target_settings`.

use std::path::Path;

use htui::agent_worker::{
    ProbedTarget, TARGET_INSTALL_RUNNING, TARGET_PROBE_RUNNING, TargetProbeReport,
    probe_kind_refused,
};
use htui::app::{Action, Handled};
use htui::store_worker::InstallFrame;
use htui::testkit::{Harness, SectionBench};
use htui::ui::tabs::settings::targets::{
    AGENTS_TITLE, ALL_LOGGED_IN, DOCKER_FORM_HEADER, INSTALLABLE, LOCAL_NOTE, NO_CONTAINER,
    NO_INSTALL_SOURCE, PROBING, SSH_DOCKER_FORM_HEADER, SSH_FORM_HEADER, UNKNOWN_PROBER,
    field_labels, local_elsewhere, local_elsewhere_not_retired, local_not_retired, no_add_kind,
    remote_volume_removal, retire_question, retire_remote_container_question,
    retire_remote_question, retire_unbound_question, retired_remote, retired_remote_container,
};
use htui::ui::tabs::settings::{SettingsSection, SettingsTab, TargetsSection};
use htui_agent::docker::container::{HostUser, login_command};
use htui_agent::install::target::{
    RemoteInstallOutcome, TargetInstallDone, TargetInstallPlan, target_install_kind_refused,
};
use htui_agent::install::tool::{Manager, ToolAction, ToolPlan, ToolRoute};
use htui_agent::install::{InstallRecord, PlanError};
use htui_agent::{ArchiveFormat, InstallPhase, InstallPlan, ManualSteps};
use htui_core::model::{Agent, BoxProbe, OsFamily, ProbedTool, target_not_bound};
use std::path::PathBuf;
use uuid::Uuid;

use super::*;

/// The fixed id of the `dev` target a frame shows, so its volume name reads the same on
/// every run.
const DEV: Uuid = Uuid::from_u128(0x0123_4567_89ab_4def_8123_4567_89ab_cdef);

/// The `(pattern, replacement)`s every frame runs under: a timestamp, the uid and gid of the
/// login command (fixed by hand where a frame shows it).
const FILTERS: [(&str, &str); 1] = [(r"\d{4}-\d\d-\d\d \d\d:\d\d UTC", "<time>")];

/// The frame width the section snapshots render at (Boxes').
const WIDTH: u16 = 100;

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

/// A bench and a section `snapshot` was delivered to as a read's reply.
async fn bench_with(snapshot: &TargetsSnapshot) -> (SectionBench, TargetsSection) {
    let bench = SectionBench::new().await;
    let mut section = TargetsSection::new();
    bench.reply(
        &mut section,
        &StoreReply::Targets(Box::new(snapshot.clone())),
    );
    let _ = bench.drained();
    (bench, section)
}

/// The `docker_box` world with `dev` (id [`DEV`]) bound to a container of this box, and the
/// read over it.
async fn with_dev() -> (MemStore, Backend, TargetsSnapshot) {
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let target = store
        .create_target(NewTarget {
            id: TargetId::from_uuid(DEV),
            name: "dev".to_owned(),
            kind: TargetKind::Docker,
            locator: json!({ "image": "img:1" }),
        })
        .await
        .expect("a docker target");
    store
        .attach_child_box(NewChildBox {
            id: BoxId::new(),
            parent: ids::BOX,
            hostname: "dev".to_owned(),
            target: target.id,
        })
        .await
        .expect("attached to this box");
    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    (store, backend, snapshot)
}

/// Records a good probe of `dev` three hours ago, with `git` in its container.
async fn probe_dev(store: &MemStore, snapshot: &TargetsSnapshot) {
    let dev = row(snapshot, "dev");
    let child = dev.bound.clone().expect("a container box");
    let at = Utc::now() - Duration::hours(3);
    store
        .record_target_probe(&TargetProbe {
            target: dev.target.id,
            at,
            by: ids::BOX,
            outcome: TargetProbeOutcome::Probed {
                child: BoxProbe {
                    box_id: child.id,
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
                os_family: OsFamily::Linux,
                arch: "x86_64".to_owned(),
                image_digest: Some(format!("sha256:{}", "0123456789abcdef".repeat(4))),
            },
        })
        .await
        .expect("a good probe");
}

/// The section's frame at [`WIDTH`]x30.
fn frame(bench: &SectionBench, section: &TargetsSection) -> String {
    bench.render_section(section, WIDTH)
}

/// The frame's words joined by single spaces, so a wrapped sentence reads as one.
fn flat(frame: &str) -> String {
    frame.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `frame` as the named snapshot, under [`FILTERS`].
#[track_caller]
fn snap(name: &str, frame: &str) {
    insta::with_settings!({ filters => FILTERS.to_vec() }, {
        insta::assert_snapshot!(name, frame);
    });
}

/// Types one key per char.
fn type_text(bench: &SectionBench, section: &mut TargetsSection, text: &str) {
    for c in text.chars() {
        bench.key(section, &c.to_string());
    }
}

/// P37: a fresh world lists the local target alone, read only.
#[tokio::test]
async fn local_only() {
    let snapshot = targets(serve(&Backend::memory(docker_box()), &StoreRequest::Targets).await);
    let (bench, mut section) = bench_with(&snapshot).await;
    let frame = frame(&bench, &section);
    assert!(flat(&frame).contains(&flat(LOCAL_NOTE)), "{frame}");
    assert!(
        bench.key_hint(&section).contains("p probe"),
        "{}",
        bench.key_hint(&section)
    );

    // `p` and `d` on the local row refuse with the worker's own sentence and send nothing.
    assert_eq!(bench.key(&mut section, "p"), Handled::Consumed);
    assert!(requests(&bench).is_empty());
    assert!(
        flat(&self::frame(&bench, &section))
            .contains(&flat(&probe_kind_refused(LOCAL_TARGET_NAME))),
        "{}",
        self::frame(&bench, &section)
    );
    bench.key(&mut section, "d");
    assert!(requests(&bench).is_empty());
    assert!(
        flat(&self::frame(&bench, &section)).contains(&flat(&local_not_retired(LOCAL_TARGET_NAME)))
    );
    bench.key(&mut section, "esc");
    snap("local_only", &self::frame(&bench, &section));
}

/// P37, P42: a docker target never probed says so, and which key probes it.
#[tokio::test]
async fn never_probed() {
    let (_, _, snapshot) = with_dev().await;
    let (bench, section) = bench_with(&snapshot).await;
    let frame = frame(&bench, &section);
    let flat = flat(&frame);
    assert!(flat.contains("dev docker unprepared"), "{frame}");
    assert!(flat.contains("never probed \u{b7} p probes it"), "{frame}");
    assert!(flat.contains(&format!("container {HOST}")) || flat.contains("container dev"));
    assert!(
        flat.contains(&format!("parent {HOST} (this box)")),
        "{frame}"
    );
    assert!(flat.contains("digest not probed"), "{frame}");
    assert!(flat.contains("last probe never"), "{frame}");
    snap("never_probed", &frame);
}

/// P37: a probed docker target shows its digest, its age and its container's agents.
#[tokio::test]
async fn docker_ready() {
    let (store, backend, snapshot) = with_dev().await;
    probe_dev(&store, &snapshot).await;
    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    assert_eq!(row(&snapshot, "dev").status, TargetStatus::Ready);
    let (bench, section) = bench_with(&snapshot).await;
    let frame = frame(&bench, &section);
    let flat = flat(&frame);
    assert!(flat.contains("dev docker ready"), "{frame}");
    assert!(flat.contains("ready \u{b7} probed 3h"), "{frame}");
    assert!(flat.contains("digest sha256:0123456789ab"), "{frame}");
    // MOD-131 P12: every probed target names the box that probed it.
    assert!(
        flat.contains(&format!("probed from {HOST} (this box)")),
        "{frame}"
    );
    snap("docker_ready", &frame);
}

/// P40: an agent not logged in shows the command a person types, never cut, then M1's
/// trailing text; one logged in reads `all logged in`.
#[tokio::test]
async fn login_hint() {
    let (store, backend, snapshot) = with_dev().await;
    probe_dev(&store, &snapshot).await;
    let child = row(&snapshot, "dev").bound.clone().expect("a container");
    let agent = demo_data().agents[0].clone();
    let at = Utc::now();
    let mut agent_row = AgentBox {
        agent_id: agent.id,
        box_id: child.id,
        enabled: false,
        version: None,
        path: None,
        probed_at: Some(at),
        quota: None,
        quota_at: None,
        updated_at: at,
        probe: Some(json!({ "status": "ready" })),
    };
    store
        .upsert_agent_box(&agent_row)
        .await
        .expect("a child row");
    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    let (bench, _) = bench_with(&snapshot).await;
    let mut section = TargetsSection::new();
    bench.reply(&mut section, &StoreReply::Targets(Box::new(snapshot)));
    assert!(
        flat(&frame(&bench, &section)).contains(&format!("logins {ALL_LOGGED_IN}")),
        "{}",
        frame(&bench, &section)
    );

    agent_row.probe = Some(json!({ "status": "unauthenticated" }));
    store
        .upsert_agent_box(&agent_row)
        .await
        .expect("a child row");
    let mut snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    // The uid and gid are this machine's; the frame pins one.
    let user = HostUser {
        uid: 1000,
        gid: 1000,
    };
    let command = login_command(Path::new("docker"), user, TargetId::from_uuid(DEV), "img:1");
    for hint in &mut snapshot.rows[0].login {
        hint.command = command.clone();
    }
    bench.reply(&mut section, &StoreReply::Targets(Box::new(snapshot)));
    let frame = frame(&bench, &section);
    assert!(
        flat(&frame).contains(&format!("logins {} run:", agent.name)),
        "{frame}"
    );
    assert_copyable(&frame, &command);
    assert!(
        flat(&frame).contains(&format!(
            "then log in to {} there as its vendor documents",
            agent.name
        )),
        "M1's trailing text follows: {frame}"
    );
    snap("login_hint", &frame);

    // MOD-44 R1 S-M1: at 80 columns too, every word of the command is whole on one line.
    let frame = bench.render_section(&section, 80);
    assert_copyable(&frame, &command);
    snap("login_hint_80", &frame);
}

/// MOD-131 P12: the `docker_box` world with `devbox`, an ssh target reaching `ci` at
/// `dev.example` on port 2222, unbound; and the read over it.
async fn with_devbox() -> (MemStore, Backend, TargetsSnapshot) {
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let snapshot = targets(
        serve(
            &backend,
            &StoreRequest::AddSshTarget {
                name: "devbox".to_owned(),
                host: "dev.example".to_owned(),
                user: Some("ci".to_owned()),
                port: Some(2222),
            },
        )
        .await,
    );
    (store, backend, snapshot)
}

/// MOD-131 P12: binds `devbox` to a remote box of this box's user, `dev-remote`, and records
/// a good probe of it by this box, with `agent` not logged in there.
async fn probe_devbox(store: &MemStore, snapshot: &TargetsSnapshot, agent: &Agent) {
    let devbox = row(snapshot, "devbox");
    let remote = store
        .bind_remote_box(NewRemoteBox {
            id: BoxId::new(),
            owner: ids::BOX,
            hostname: "dev-remote".to_owned(),
            os_family: OsFamily::Linux,
            target: devbox.target.id,
        })
        .await
        .expect("bound")
        .child
        .id;
    let at = Utc::now() - Duration::hours(3);
    store
        .upsert_agent_box(&AgentBox {
            agent_id: agent.id,
            box_id: remote,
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
        .expect("a remote row");
    store
        .record_target_probe(&TargetProbe {
            target: devbox.target.id,
            at,
            by: ids::BOX,
            outcome: TargetProbeOutcome::Probed {
                child: BoxProbe {
                    box_id: remote,
                    os_version: "Debian 12".to_owned(),
                    cpu: "a remote CPU".to_owned(),
                    ram_mb: Some(8192),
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
                os_family: OsFamily::Linux,
                arch: "x86_64".to_owned(),
                image_digest: None,
            },
        })
        .await
        .expect("a good probe");
}

/// The section over `snapshot` with `name` selected.
async fn bench_on(snapshot: &TargetsSnapshot, name: &str) -> (SectionBench, TargetsSection) {
    let mut snapshot = snapshot.clone();
    snapshot.added = Some(row(&snapshot, name).target.id);
    bench_with(&snapshot).await
}

/// MOD-131 P12: a never-probed ssh target shows its host, user and port, no box yet, and
/// reads `unprepared` until its first probe binds it (M2 P30); it is not another box's to
/// manage.
#[tokio::test]
async fn ssh_never_probed() {
    let (_, _, snapshot) = with_devbox().await;
    let (bench, section) = bench_on(&snapshot, "devbox").await;
    let frame = frame(&bench, &section);
    let flat = flat(&frame);
    assert!(flat.contains("devbox ssh unprepared"), "{frame}");
    for line in [
        "kind ssh",
        "host dev.example",
        "user ci",
        "port 2222",
        "box none yet",
        "status unprepared",
        "why no box yet \u{b7} p probes it",
        "last probe never",
    ] {
        assert!(flat.contains(line), "{line}: {frame}");
    }
    assert!(!flat.contains("probed from"), "{frame}");
    assert!(!flat.contains("image"), "{frame}");
    snap("ssh_never_probed", &frame);
}

/// MOD-131 P12: a probed ssh target names its remote box and the box that probed it, and
/// draws the ssh login command whole; `p` probes it and `d` asks without a volume.
#[tokio::test]
async fn ssh_probed() {
    let (store, backend, snapshot) = with_devbox().await;
    let agent = demo_data().agents[0].clone();
    probe_devbox(&store, &snapshot, &agent).await;
    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    let (bench, mut section) = bench_on(&snapshot, "devbox").await;
    let frame = frame(&bench, &section);
    let flat = flat(&frame);
    let command = "ssh -t -p 2222 -l ci -- dev.example";
    for line in [
        "box dev-remote",
        &format!("probed from {HOST} (this box)"),
        &format!("agents {} unauthenticated", agent.name),
        &format!("logins {} run: {command}", agent.name),
    ] {
        assert!(flat.contains(line), "{line}: {frame}");
    }
    assert_copyable(&frame, command);
    snap("ssh_probed", &frame);

    bench.key(&mut section, "p");
    assert!(matches!(
        requests(&bench)[..],
        [StoreRequest::ProbeTarget(_)]
    ));
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "probe_target",
            message: "x".to_owned(),
        },
    );
    bench.key(&mut section, "d");
    let frame = self::frame(&bench, &section);
    assert!(
        self::flat(&frame).contains(&self::flat(&retire_remote_question("devbox"))),
        "{frame}"
    );
    assert!(!frame.contains("volume"), "{frame}");
}

/// MOD-131 R1 (F3): `d` on an ssh target no probe has bound asks without promising a
/// remote box, and once it applied the notice is [`retired_remote`].
#[tokio::test]
async fn an_unbound_ssh_retire_names_no_remote_box() {
    let (_, backend, snapshot) = with_devbox().await;
    assert!(row(&snapshot, "devbox").bound.is_none());
    let (bench, mut section) = bench_on(&snapshot, "devbox").await;
    bench.key(&mut section, "d");
    let frame = frame(&bench, &section);
    assert!(
        flat(&frame).contains(&flat(&retire_unbound_question("devbox"))),
        "{frame}"
    );
    assert!(!frame.contains("remote box"), "{frame}");
    snap("ssh_retire_unbound", &frame);

    bench.key(&mut section, "y");
    let request = requests(&bench).pop().expect("the retire");
    let reply = serve(&backend, &request).await;
    bench.reply(&mut section, &reply);
    let frame = self::frame(&bench, &section);
    assert!(
        flat(&frame).contains(&flat(&retired_remote("devbox"))),
        "{frame}"
    );
    assert!(!frame.contains("volume"), "{frame}");
}

/// MOD-131 R1 (F3): the retire sentences of an ssh target, pinned.
#[test]
fn the_ssh_retire_sentences() {
    assert_eq!(
        retire_unbound_question("devbox"),
        "retire target devbox? It has no box yet; nothing stays listed in Settings \u{203a} \
             Boxes."
    );
    assert_eq!(retired_remote("devbox"), "retired target devbox");
}

/// MOD-131 R1 (F3): off Linux `n` offers no kind, and says why for both: docker's refusal
/// and ssh's, which `docs/htui-ssh.md` quotes.
#[test]
fn no_kind_here_names_both_refusals() {
    let sentence = no_add_kind();
    assert!(
        sentence.contains(&htui_agent::docker::not_linux()),
        "{sentence}"
    );
    assert!(
        sentence.contains(&htui_agent::ssh::ssh_not_linux()),
        "{sentence}"
    );
}

/// MOD-131 P12, R1 (F3): a bound ssh target whose last probe failed reads `unreachable`, with
/// the error's first line as its why (M2 P30: the `probe error` row is off Linux's alone); a
/// prober no longer listed reads as [`UNKNOWN_PROBER`].
#[tokio::test]
async fn ssh_probe_error_and_an_unknown_prober() {
    let (store, backend, snapshot) = with_devbox().await;
    let agent = demo_data().agents[0].clone();
    probe_devbox(&store, &snapshot, &agent).await;
    store
        .record_target_probe(&TargetProbe {
            target: row(&snapshot, "devbox").target.id,
            at: Utc::now() - Duration::hours(1),
            by: ids::BOX,
            outcome: TargetProbeOutcome::Failed {
                error: "\ndevbox cannot be reached over ssh: no route\nmore detail".to_owned(),
            },
        })
        .await
        .expect("a failed probe");
    let mut snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    let (bench, section) = bench_on(&snapshot, "devbox").await;
    let frame = frame(&bench, &section);
    let flat = flat(&frame);
    for line in [
        "status unreachable",
        "why devbox cannot be reached over ssh: no route",
    ] {
        assert!(flat.contains(line), "{line}: {frame}");
    }
    assert!(!flat.contains("probe error"), "{frame}");
    assert!(!flat.contains("more detail"), "{frame}");
    snap("ssh_probe_error", &frame);

    // The prober's box is not listed (removed, or another user's).
    snapshot
        .rows
        .iter_mut()
        .find(|row| row.target.name == "devbox")
        .expect("devbox")
        .probed_from = None;
    let (bench, section) = bench_on(&snapshot, "devbox").await;
    let frame = self::frame(&bench, &section);
    assert!(
        self::flat(&frame).contains(&format!("probed from {UNKNOWN_PROBER}")),
        "{frame}"
    );
}

/// MOD-131 P12: the add form opens on its name with the kind row above; `Up` reaches the
/// kind, `Right` makes it ssh with its own header and fields, and `Enter` sends an
/// `AddSshTarget` with a blank user and port left out.
#[tokio::test]
async fn the_form_adds_an_ssh_target() {
    let (_, _, snapshot) = with_dev().await;
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.key(&mut section, "n");
    type_text(&bench, &mut section, "devbox");
    bench.key(&mut section, "up");
    bench.key(&mut section, "right");
    let frame = frame(&bench, &section);
    assert!(frame.contains(SSH_FORM_HEADER), "{frame}");
    for label in field_labels(TargetKind::Ssh) {
        assert!(frame.contains(label), "{label}: {frame}");
    }
    assert!(!frame.contains("image"), "{frame}");
    assert!(frame.contains("devbox"), "the name is kept: {frame}");
    bench.key(&mut section, "down");
    bench.key(&mut section, "down");
    type_text(&bench, &mut section, "dev.example");
    snap("add_form_ssh", &self::frame(&bench, &section));
    bench.key(&mut section, "enter");
    match &requests(&bench)[..] {
        [
            StoreRequest::AddSshTarget {
                name,
                host,
                user,
                port,
            },
        ] => {
            assert_eq!(name, "devbox");
            assert_eq!(host, "dev.example");
            assert_eq!(*user, None);
            assert_eq!(*port, None);
        }
        other => panic!("one ssh add: {other:?}"),
    }
    assert!(bench.key_hint(&section).contains("saving\u{2026}"));

    // `Left` goes back to docker, its header and fields.
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.key(&mut section, "n");
    bench.key(&mut section, "up");
    bench.key(&mut section, "right");
    bench.key(&mut section, "left");
    let frame = self::frame(&bench, &section);
    assert!(frame.contains(DOCKER_FORM_HEADER), "{frame}");
    assert!(frame.contains("image"), "{frame}");
}

/// MOD-131 P12: a port that is not a number from 1 to 65535, or a bad host, is refused in
/// the form with the worker's sentence, sends nothing, and focuses the field refused.
#[tokio::test]
async fn a_refused_ssh_add_names_the_field() {
    let (_, _, snapshot) = with_dev().await;
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.key(&mut section, "n");
    type_text(&bench, &mut section, "devbox");
    bench.key(&mut section, "up");
    bench.key(&mut section, "right");
    // name, host, user, port.
    for _ in 0..4 {
        bench.key(&mut section, "down");
    }
    type_text(&bench, &mut section, "x22");
    bench.key(&mut section, "enter");
    assert!(requests(&bench).is_empty());
    assert!(
        flat(&frame(&bench, &section)).contains(&flat(&ssh_port_refused("x22"))),
        "{}",
        frame(&bench, &section)
    );
    bench.key(&mut section, "backspace");
    bench.key(&mut section, "backspace");
    bench.key(&mut section, "backspace");
    bench.key(&mut section, "enter");
    assert!(requests(&bench).is_empty(), "the host is empty");
    assert!(flat(&frame(&bench, &section)).contains(&flat(&ssh_host_refused(""))));
    // The focus went to the host: what is typed lands there.
    type_text(&bench, &mut section, "dev.example");
    bench.key(&mut section, "enter");
    match &requests(&bench)[..] {
        [StoreRequest::AddSshTarget { host, port, .. }] => {
            assert_eq!(host, "dev.example");
            assert_eq!(*port, None);
        }
        other => panic!("one ssh add: {other:?}"),
    }
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "add_ssh_target",
            message: target_name_taken("devbox"),
        },
    );
    assert!(section.captures_input(), "the form stays open");
    assert!(!bench.key_hint(&section).contains("saving"));
}

/// The fixed id of the `remote-dev` ssh_docker target a frame shows, so its volume name
/// reads the same on every run.
const REMOTE_DEV: Uuid = Uuid::from_u128(0x0123_4567_89ab_4def_8123_4567_89ab_0d0c);

/// MOD-131 M3 P46: the `docker_box` world with `remote-dev` (id [`REMOTE_DEV`]), an
/// ssh_docker target from `example/dev:1` reaching `ci` at `dev.example` on port 2222,
/// unbound; and the read over it.
async fn with_remote_dev() -> (MemStore, Backend, TargetsSnapshot) {
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    store
        .create_target(NewTarget {
            id: TargetId::from_uuid(REMOTE_DEV),
            name: "remote-dev".to_owned(),
            kind: TargetKind::SshDocker,
            locator: json!({
                "host": "dev.example",
                "user": "ci",
                "port": 2222,
                "image": "example/dev:1",
            }),
        })
        .await
        .expect("an ssh_docker target");
    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    (store, backend, snapshot)
}

/// MOD-131 M3 P43: binds `remote-dev` to a machine `dev-machine` of this box's user and a
/// container `remote-dev` under it, records the machine's probe with `docker`, and a good
/// probe of the image by this box, with `agent` not logged in there.
async fn probe_remote_dev(store: &MemStore, snapshot: &TargetsSnapshot, agent: &Agent) {
    let remote = row(snapshot, "remote-dev");
    let (machine, container) = (BoxId::new(), BoxId::new());
    store
        .bind_remote_container(htui_core::model::NewRemoteContainer {
            machine,
            container,
            owner: ids::BOX,
            hostname: "dev-machine".to_owned(),
            os_family: OsFamily::Linux,
            arch: std::env::consts::ARCH.to_owned(),
            container_hostname: "remote-dev".to_owned(),
            target: remote.target.id,
        })
        .await
        .expect("bound");
    let at = Utc::now() - Duration::hours(3);
    let probe = |box_id: BoxId, tags: &[&str]| BoxProbe {
        box_id,
        os_version: "Debian 12".to_owned(),
        cpu: "a remote CPU".to_owned(),
        ram_mb: Some(8192),
        gpu_present: false,
        gpu_vendor: None,
        tools: tags
            .iter()
            .map(|name| ProbedTool {
                name: (*name).to_owned(),
                version: "2.0".to_owned(),
                path: format!("/usr/bin/{name}"),
            })
            .collect(),
        probed_tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        htui_version: "9.9.9".to_owned(),
        spec_digest: "ab".repeat(32),
        probed_at: at,
    };
    store
        .record_box_probe(&probe(machine, &["docker", "git"]))
        .await
        .expect("the machine's probe");
    store
        .upsert_agent_box(&AgentBox {
            agent_id: agent.id,
            box_id: container,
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
        .expect("a container row");
    store
        .record_target_probe(&TargetProbe {
            target: remote.target.id,
            at,
            by: ids::BOX,
            outcome: TargetProbeOutcome::Probed {
                child: probe(container, &["git"]),
                os_family: OsFamily::Linux,
                arch: "x86_64".to_owned(),
                image_digest: Some(format!("sha256:{}", "0123456789abcdef".repeat(4))),
            },
        })
        .await
        .expect("a good probe");
}

/// MOD-131 M3 P46: a never-probed ssh_docker target shows its host, user, port and image,
/// no box yet, and reads `unprepared` until its first probe binds it; it is not another
/// box's to manage.
#[tokio::test]
async fn ssh_docker_never_probed() {
    let (_, _, snapshot) = with_remote_dev().await;
    let (bench, section) = bench_on(&snapshot, "remote-dev").await;
    let frame = frame(&bench, &section);
    let flat = flat(&frame);
    assert!(flat.contains("ssh_docker unprepared"), "{frame}");
    for line in [
        "kind ssh_docker",
        "host dev.example",
        "user ci",
        "port 2222",
        "image example/dev:1",
        "digest not probed",
        "container none yet",
        "machine \u{2014}",
        "status unprepared",
        "why no box yet \u{b7} p probes it",
        "last probe never",
    ] {
        assert!(flat.contains(line), "{line}: {frame}");
    }
    assert!(!flat.contains("probed from"), "{frame}");
    snap("ssh_docker_never_probed", &frame);
}

/// MOD-131 M3 P46: a probed ssh_docker target names its container, its machine, the image's
/// digest and the box that probed it, and draws the login command whole; `p` probes it and
/// `d` asks naming the logins volume kept on the remote (F3), and once the retire applied the
/// notice gives the command that removes it there.
#[tokio::test]
async fn ssh_docker_probed() {
    let (store, backend, snapshot) = with_remote_dev().await;
    let agent = demo_data().agents[0].clone();
    probe_remote_dev(&store, &snapshot, &agent).await;
    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    let remote = row(&snapshot, "remote-dev");
    assert_eq!(remote.status, TargetStatus::Ready);
    let command = htui_agent::ssh::docker_probe::login_command(
        Path::new("ssh"),
        &htui_agent::ssh::docker::SshDockerLocator::of(&remote.target).expect("a locator"),
        remote.target.id,
    );
    assert_eq!(remote.login.len(), 1);
    assert_eq!(remote.login[0].command, command);
    let (bench, mut section) = bench_on(&snapshot, "remote-dev").await;
    let frame = frame(&bench, &section);
    let flat = flat(&frame);
    for line in [
        "ssh_docker ready",
        "container remote-dev",
        "machine dev-machine",
        "digest sha256:0123456789ab",
        &format!("probed from {HOST} (this box)"),
        &format!("agents {} unauthenticated", agent.name),
        &format!("logins {} run:", agent.name),
    ] {
        assert!(flat.contains(line), "{line}: {frame}");
    }
    assert_copyable(&frame, &command);
    snap("ssh_docker_probed", &frame);

    bench.key(&mut section, "p");
    assert!(matches!(
        requests(&bench)[..],
        [StoreRequest::ProbeTarget(_)]
    ));
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "probe_target",
            message: "x".to_owned(),
        },
    );
    bench.key(&mut section, "d");
    let frame = self::frame(&bench, &section);
    let volume = htui_agent::docker::home_volume(remote.target.id);
    assert!(
        self::flat(&frame).contains(&self::flat(&retire_remote_container_question(
            "remote-dev",
            remote.target.id
        ))),
        "{frame}"
    );
    assert!(self::flat(&frame).contains(&volume), "{frame}");

    bench.key(&mut section, "y");
    let request = requests(&bench).pop().expect("the retire");
    let reply = serve(&backend, &request).await;
    bench.reply(&mut section, &reply);
    let frame = self::frame(&bench, &section);
    let removal = format!("ssh -p 2222 -l ci -- dev.example docker volume rm {volume}");
    assert!(
        self::flat(&frame).contains(&self::flat(&retired_remote_container(
            "remote-dev",
            &removal
        ))),
        "{frame}"
    );
}

/// MOD-131 M3 F3: the retire sentences of a bound ssh_docker target name its logins volume
/// on the remote and the command that removes it there, as `docs/htui-ssh.md` gives it.
#[test]
fn the_ssh_docker_retire_sentences() {
    let id = TargetId::from_uuid(REMOTE_DEV);
    let volume = htui_agent::docker::home_volume(id);
    assert_eq!(
        retire_remote_container_question("remote-dev", id),
        format!(
            "retire target remote-dev? Its container box and its remote machine stay listed \
                 in Settings \u{203a} Boxes; the logins volume {volume} is kept on the remote."
        )
    );
    let locator = htui_agent::ssh::SshLocator {
        host: "dev.example".to_owned(),
        user: Some("ci".to_owned()),
        port: Some(2222),
    };
    assert_eq!(
        remote_volume_removal(&locator, id),
        format!("ssh -p 2222 -l ci -- dev.example docker volume rm {volume}")
    );
    let bare = htui_agent::ssh::SshLocator {
        host: "dev.example".to_owned(),
        user: None,
        port: None,
    };
    assert_eq!(
        remote_volume_removal(&bare, id),
        format!("ssh -- dev.example docker volume rm {volume}")
    );
    assert_eq!(
        retired_remote_container("remote-dev", "ssh -- h docker volume rm v"),
        "retired target remote-dev \u{b7} ssh -- h docker volume rm v removes its logins"
    );
}

/// MOD-131 M3 P46: a bound ssh_docker target whose last probe failed reads `unreachable`,
/// with the error's first line as its why; a machine probed without the `docker` tag and no
/// probe error reads [`REMOTE_NO_DOCKER_TAG`](target_settings::REMOTE_NO_DOCKER_TAG).
#[tokio::test]
async fn ssh_docker_probe_error() {
    let (store, backend, snapshot) = with_remote_dev().await;
    let agent = demo_data().agents[0].clone();
    probe_remote_dev(&store, &snapshot, &agent).await;
    store
        .record_target_probe(&TargetProbe {
            target: row(&snapshot, "remote-dev").target.id,
            at: Utc::now() - Duration::hours(1),
            by: ids::BOX,
            outcome: TargetProbeOutcome::Failed {
                error: "\nno `docker` on the PATH of dev.example's login\nmore detail".to_owned(),
            },
        })
        .await
        .expect("a failed probe");
    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    let (bench, section) = bench_on(&snapshot, "remote-dev").await;
    let frame = frame(&bench, &section);
    let flat = flat(&frame);
    for line in [
        "status unreachable",
        "why no `docker` on the PATH of dev.example's login",
    ] {
        assert!(flat.contains(line), "{line}: {frame}");
    }
    assert!(!flat.contains("more detail"), "{frame}");
    assert!(!flat.contains("probe error"), "{frame}");
    snap("ssh_docker_probe_error", &frame);

    // F3 (L6): where the kind reads `planned` (off Linux), the error's first line is the
    // `probe error` row, as an ssh target's.
    let mut snapshot = snapshot;
    snapshot
        .rows
        .iter_mut()
        .find(|row| row.target.name == "remote-dev")
        .expect("remote-dev")
        .status = TargetStatus::Planned;
    let (bench, section) = bench_on(&snapshot, "remote-dev").await;
    let frame = self::frame(&bench, &section);
    let flat = self::flat(&frame);
    assert!(
        flat.contains("probe error no `docker` on the PATH of dev.example's login"),
        "{frame}"
    );
    assert!(!flat.contains("more detail"), "{frame}");

    // The machine lost its `docker` tag, and the target has no probe error.
    let remote = snapshot
        .rows
        .iter_mut()
        .find(|row| row.target.name == "remote-dev")
        .expect("remote-dev");
    remote.target.probe_error = None;
    remote
        .host
        .as_mut()
        .expect("the machine")
        .probed_tags
        .clear();
    remote.status = TargetStatus::Unreachable;
    let (bench, section) = bench_on(&snapshot, "remote-dev").await;
    let frame = self::frame(&bench, &section);
    assert!(
        self::flat(&frame).contains(&format!(
            "why {} \u{b7} p probes it",
            target_settings::REMOTE_NO_DOCKER_TAG
        )),
        "{frame}"
    );
}

/// MOD-131 M3 P46: the kind row cycles `docker → ssh → ssh_docker` and back to docker;
/// ssh_docker has its own header and the fields name, host, user, port and image, and
/// `Enter` sends an `AddSshDockerTarget` with a blank user and port left out.
#[tokio::test]
async fn the_form_adds_an_ssh_docker_target() {
    let (_, _, snapshot) = with_dev().await;
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.key(&mut section, "n");
    type_text(&bench, &mut section, "remote-dev");
    bench.key(&mut section, "up");
    bench.key(&mut section, "right");
    assert!(frame(&bench, &section).contains(SSH_FORM_HEADER));
    bench.key(&mut section, "right");
    let frame = frame(&bench, &section);
    assert!(frame.contains(SSH_DOCKER_FORM_HEADER), "{frame}");
    assert_eq!(
        field_labels(TargetKind::SshDocker),
        ["name", "host", "user", "port", "image"]
    );
    for label in field_labels(TargetKind::SshDocker) {
        assert!(frame.contains(label), "{label}: {frame}");
    }
    assert!(frame.contains("remote-dev"), "the name is kept: {frame}");
    bench.key(&mut section, "down");
    bench.key(&mut section, "down");
    type_text(&bench, &mut section, "dev.example");
    for _ in 0..3 {
        bench.key(&mut section, "down");
    }
    type_text(&bench, &mut section, "example/dev:1");
    snap("add_form_ssh_docker", &self::frame(&bench, &section));
    bench.key(&mut section, "enter");
    match &requests(&bench)[..] {
        [
            StoreRequest::AddSshDockerTarget {
                name,
                host,
                user,
                port,
                image,
            },
        ] => {
            assert_eq!(name, "remote-dev");
            assert_eq!(host, "dev.example");
            assert_eq!(*user, None);
            assert_eq!(*port, None);
            assert_eq!(image, "example/dev:1");
        }
        other => panic!("one ssh_docker add: {other:?}"),
    }
    assert!(bench.key_hint(&section).contains("saving\u{2026}"));

    // One more `Right` wraps to docker.
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.key(&mut section, "n");
    bench.key(&mut section, "up");
    for _ in 0..3 {
        bench.key(&mut section, "right");
    }
    let frame = self::frame(&bench, &section);
    assert!(frame.contains(DOCKER_FORM_HEADER), "{frame}");
}

/// MOD-131 M3 P46: a refused ssh_docker add names the field refused, in the worker's order
/// (port, host, image, name), sends nothing, and focuses that field.
#[tokio::test]
async fn a_refused_ssh_docker_add_names_the_field() {
    let (_, _, snapshot) = with_dev().await;
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.key(&mut section, "n");
    bench.key(&mut section, "up");
    bench.key(&mut section, "right");
    bench.key(&mut section, "right");
    // kind, name, host, user, port.
    for _ in 0..4 {
        bench.key(&mut section, "down");
    }
    type_text(&bench, &mut section, "x22");
    bench.key(&mut section, "enter");
    assert!(requests(&bench).is_empty());
    assert!(flat(&frame(&bench, &section)).contains(&flat(&ssh_port_refused("x22"))));
    for _ in 0..3 {
        bench.key(&mut section, "backspace");
    }
    bench.key(&mut section, "enter");
    assert!(requests(&bench).is_empty(), "the host is empty");
    assert!(flat(&frame(&bench, &section)).contains(&flat(&ssh_host_refused(""))));
    // The focus went to the host.
    type_text(&bench, &mut section, "dev.example");
    bench.key(&mut section, "enter");
    assert!(requests(&bench).is_empty(), "the image is empty");
    assert!(flat(&frame(&bench, &section)).contains(&flat(&image_refused(""))));
    // The focus went to the image.
    type_text(&bench, &mut section, "img:1");
    bench.key(&mut section, "enter");
    assert!(requests(&bench).is_empty(), "the name is empty");
    assert!(flat(&frame(&bench, &section)).contains(&flat(
        &htui_core::model::target_name_refusal("").expect("an empty name is refused")
    )));
    // The focus went to the name.
    type_text(&bench, &mut section, "remote-dev");
    bench.key(&mut section, "enter");
    match &requests(&bench)[..] {
        [
            StoreRequest::AddSshDockerTarget {
                name, host, image, ..
            },
        ] => {
            assert_eq!(name, "remote-dev");
            assert_eq!(host, "dev.example");
            assert_eq!(image, "img:1");
        }
        other => panic!("one ssh_docker add: {other:?}"),
    }
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "add_ssh_docker_target",
            message: target_name_taken("remote-dev"),
        },
    );
    assert!(section.captures_input(), "the form stays open");
    assert!(!bench.key_hint(&section).contains("saving"));
}

/// The form's `F1` box lists the kind row's choice keys (`PICK` on `TARGETS_FORM`).
#[tokio::test]
async fn the_form_help_lists_the_choice() {
    let mut harness = Harness::over(docker_box())
        .with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
            TargetsSection::new(),
        )])))
        .size(WIDTH, 30);
    harness.settle().await;
    harness.key("n");
    harness.key("f1");
    let frame = harness.render();
    assert!(frame.contains("Choice:"), "{frame}");
    assert!(frame.contains("\u{2190}/\u{2192} choose"), "{frame}");
    insta::assert_snapshot!("add_form_help", frame);
}

/// MOD-44 R1 S-M1: `command` is drawn on lines of its own, below its `run:` label, broken
/// only at its spaces: read in order, the words on those lines are the command's, and a word
/// wider than the pane stays alone on its line, clipped by the pane, never continued on the
/// next.
#[track_caller]
fn assert_copyable(frame: &str, command: &str) {
    let words: Vec<&str> = command.split(' ').collect();
    let lines: Vec<&str> = frame.lines().collect();
    let start = lines
        .iter()
        .position(|line| line.trim_start().starts_with(words[0]))
        .unwrap_or_else(|| panic!("the command starts a line: {frame}"));
    let mut at = 0;
    for line in &lines[start..] {
        let on_line: Vec<&str> = line.split_whitespace().collect();
        for got in &on_line {
            let Some(want) = words.get(at) else { break };
            let clipped = on_line.len() == 1 && want.starts_with(got);
            assert!(
                got == want || clipped,
                "word {at} is {want:?}, drawn {got:?}: {frame}"
            );
            at += 1;
        }
        if at == words.len() {
            return;
        }
    }
    panic!("the command is not all drawn: {frame}");
}

/// P43: each key sends the request its act names: `p` probes, `d` then `y` retires on the
/// row's token, `r` reads, `n` opens the form and sends nothing.
#[tokio::test]
async fn each_key_sends_the_request_its_act_names() {
    let (_, _, snapshot) = with_dev().await;
    let dev = row(&snapshot, "dev").target.clone();
    let (bench, mut section) = bench_with(&snapshot).await;

    bench.key(&mut section, "r");
    assert!(matches!(requests(&bench)[..], [StoreRequest::Targets]));

    bench.key(&mut section, "p");
    match &requests(&bench)[..] {
        [StoreRequest::ProbeTarget(id)] => assert_eq!(*id, dev.id),
        other => panic!("one probe: {other:?}"),
    }
    // A second `p` while it runs is refused here, before the worker would.
    bench.key(&mut section, "p");
    assert!(requests(&bench).is_empty());
    assert!(flat(&frame(&bench, &section)).contains(&flat(TARGET_PROBE_RUNNING)));

    bench.key(&mut section, "d");
    assert!(requests(&bench).is_empty(), "d only asks");
    bench.key(&mut section, "y");
    match &requests(&bench)[..] {
        [StoreRequest::RetireTarget { id, expected }] => {
            assert_eq!(*id, dev.id);
            assert_eq!(*expected, dev.updated_at);
        }
        other => panic!("one retire: {other:?}"),
    }

    let (bench, mut section) = bench_with(&snapshot).await;
    bench.key(&mut section, "n");
    assert!(requests(&bench).is_empty());
    assert!(frame(&bench, &section).contains("new docker target"));
}

/// P43: a rebound `probe` moves the probe: `p` does nothing and `P` probes.
#[tokio::test]
async fn a_rebound_probe_key_moves_the_probe() {
    let (_, _, snapshot) = with_dev().await;
    let keys = htui::keys::load_str("version = 2\n[settings.targets]\nprobe = [\"P\"]\n")
        .expect("the file loads");
    let bench = SectionBench::new().await.with_keys(keys);
    let mut section = TargetsSection::new();
    bench.reply(
        &mut section,
        &StoreReply::Targets(Box::new(snapshot.clone())),
    );
    let _ = bench.drained();

    assert_eq!(bench.key(&mut section, "p"), Handled::Pass);
    assert!(requests(&bench).is_empty());
    bench.key(&mut section, "P");
    assert!(matches!(
        requests(&bench)[..],
        [StoreRequest::ProbeTarget(_)]
    ));
    assert!(bench.key_hint(&section).contains("P probe"));
    // The why names the bound key too (P42).
    let fresh = TargetsSection::new();
    let mut fresh = fresh;
    bench.reply(&mut fresh, &StoreReply::Targets(Box::new(snapshot)));
    assert!(flat(&frame(&bench, &fresh)).contains("never probed \u{b7} P probes it"));
}

/// The form: `Tab`/`Down` next, `Shift+Tab`/`Up` previous, `Enter` adds, `Esc` cancels.
#[tokio::test]
async fn the_form_moves_between_fields() {
    let (_, _, snapshot) = with_dev().await;
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.key(&mut section, "n");
    assert!(section.captures_input());
    type_text(&bench, &mut section, "a");
    bench.key(&mut section, "tab");
    type_text(&bench, &mut section, "img:2");
    bench.key(&mut section, "backtab");
    type_text(&bench, &mut section, "b");
    bench.key(&mut section, "down");
    type_text(&bench, &mut section, "x");
    bench.key(&mut section, "up");
    type_text(&bench, &mut section, "c");
    snap("add_form", &frame(&bench, &section));
    bench.key(&mut section, "enter");
    match &requests(&bench)[..] {
        [StoreRequest::AddDockerTarget { name, image }] => {
            assert_eq!(name, "abc");
            assert_eq!(image, "img:2x");
        }
        other => panic!("one add: {other:?}"),
    }
    assert!(bench.key_hint(&section).contains("saving\u{2026}"));

    let (bench, mut section) = bench_with(&snapshot).await;
    bench.key(&mut section, "n");
    type_text(&bench, &mut section, "a");
    assert_eq!(bench.key(&mut section, "esc"), Handled::Consumed);
    assert!(!section.captures_input());
    assert!(requests(&bench).is_empty());
}

/// The form refuses an empty image or a bad name with the worker's own sentences and sends
/// nothing; a refusal from the store keeps the form and its text, with the store's sentence.
#[tokio::test]
async fn a_refused_add_keeps_the_form_and_its_text() {
    let (_, _, snapshot) = with_dev().await;
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.key(&mut section, "n");
    type_text(&bench, &mut section, "dev");
    bench.key(&mut section, "enter");
    assert!(requests(&bench).is_empty());
    assert!(flat(&frame(&bench, &section)).contains(&flat(&image_refused("dev"))));
    // The focus went to the image: what is typed lands there.
    type_text(&bench, &mut section, "img:1");
    bench.key(&mut section, "enter");
    assert!(matches!(
        requests(&bench)[..],
        [StoreRequest::AddDockerTarget { .. }]
    ));

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "add_docker_target",
            message: target_name_taken("dev"),
        },
    );
    assert!(section.captures_input(), "the form stays open");
    let frame = frame(&bench, &section);
    assert!(
        flat(&frame).contains(&flat(&target_name_taken("dev"))),
        "{frame}"
    );
    assert!(frame.contains("img:1"), "the text is kept: {frame}");
    assert!(!bench.key_hint(&section).contains("saving"));
}

/// P38: an add that applied closes the form, selects the new row and names the probe key.
#[tokio::test]
async fn an_applied_add_selects_the_new_row() {
    let backend = Backend::memory(docker_box());
    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.key(&mut section, "n");
    type_text(&bench, &mut section, "dev");
    bench.key(&mut section, "tab");
    type_text(&bench, &mut section, "img:1");
    bench.key(&mut section, "enter");
    let request = requests(&bench).pop().expect("the add");
    let reply = serve(&backend, &request).await;
    bench.reply(&mut section, &reply);
    assert!(!section.captures_input());
    let frame = frame(&bench, &section);
    assert!(
        flat(&frame).contains("added target dev \u{b7} p probes it"),
        "{frame}"
    );
    assert!(
        flat(&frame).contains("image img:1"),
        "the new row is selected: {frame}"
    );
}

/// P41: `d` asks; `n` and `Esc` send nothing; `y` sends the row's token; a stale answer closes
/// the question with `changed elsewhere`.
#[tokio::test]
async fn the_retire_question() {
    let (store, backend, snapshot) = with_dev().await;
    let dev = row(&snapshot, "dev").target.clone();
    let (bench, mut section) = bench_with(&snapshot).await;

    bench.key(&mut section, "d");
    let frame = frame(&bench, &section);
    assert!(
        flat(&frame).contains(&flat(&format!("{} y / n", retire_question("dev", dev.id)))),
        "{frame}"
    );
    assert!(bench.key_hint(&section).contains("y retire"));
    snap("retire_question", &frame);
    bench.key(&mut section, "n");
    assert!(requests(&bench).is_empty());
    bench.key(&mut section, "d");
    bench.key(&mut section, "esc");
    assert!(requests(&bench).is_empty());
    assert!(!frame_has_question(&bench, &section));

    // The token goes stale under the question (a probe moves `updated_at`, M1 P12).
    bench.key(&mut section, "d");
    probe_dev(&store, &snapshot).await;
    bench.key(&mut section, "y");
    let request = requests(&bench).pop().expect("the retire");
    match &request {
        StoreRequest::RetireTarget { expected, .. } => assert_eq!(*expected, dev.updated_at),
        other => panic!("a retire: {other:?}"),
    }
    let reply = serve(&backend, &request).await;
    assert!(matches!(reply, StoreReply::TargetsStale(_)), "{reply:?}");
    bench.reply(&mut section, &reply);
    let frame = self::frame(&bench, &section);
    assert!(frame.contains("changed elsewhere"), "{frame}");
    assert!(flat(&frame).contains("d asks again"), "{frame}");
    assert!(!bench.key_hint(&section).contains("saving"));
    snap("stale", &frame);

    // Asked again on the fresh token, it applies and the row goes.
    bench.key(&mut section, "d");
    bench.key(&mut section, "y");
    let request = requests(&bench).pop().expect("the retire");
    let reply = serve(&backend, &request).await;
    bench.reply(&mut section, &reply);
    let frame = self::frame(&bench, &section);
    assert!(flat(&frame).contains("retired target dev"), "{frame}");
    assert!(!frame.contains("dev  docker"), "{frame}");
}

/// Whether the retire question is on screen.
fn frame_has_question(bench: &SectionBench, section: &TargetsSection) -> bool {
    frame(bench, section).contains("retire target")
}

/// P41: `target_in_use` arrives as `Failed`; its sentence is the notice and the question
/// closes.
#[tokio::test]
async fn a_refused_retire_says_why() {
    let (_, _, snapshot) = with_dev().await;
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.key(&mut section, "d");
    bench.key(&mut section, "y");
    let _ = requests(&bench);
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "retire_target",
            message: "target dev is in use by project p1".to_owned(),
        },
    );
    let frame = frame(&bench, &section);
    assert!(
        frame.contains("target dev is in use by project p1"),
        "{frame}"
    );
    assert!(!frame_has_question(&bench, &section));
    // The question closed: `y` is no longer an answer.
    bench.key(&mut section, "y");
    assert!(requests(&bench).is_empty());
}

/// P39: `p` marks the row `probing…` until the report, which asks for a fresh read.
#[tokio::test]
async fn probing() {
    let (_, _, snapshot) = with_dev().await;
    let dev = row(&snapshot, "dev").target.clone();
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.key(&mut section, "p");
    let _ = requests(&bench);
    let frame = frame(&bench, &section);
    assert!(
        flat(&frame).contains(&format!("dev docker {PROBING}")),
        "{frame}"
    );
    assert!(bench.key_hint(&section).ends_with(PROBING));
    snap("probing", &frame);

    bench.reply(
        &mut section,
        &StoreReply::TargetProbed(Box::new(TargetProbeReport {
            target: dev.id,
            name: "dev".to_owned(),
            outcome: Err("no usable docker CLI on this box".to_owned()),
            login: Vec::new(),
        })),
    );
    assert!(matches!(requests(&bench)[..], [StoreRequest::Targets]));
    let frame = self::frame(&bench, &section);
    assert!(!frame.contains(PROBING));
    // The outcome is the section's notice too (P39, MOD-44 R1 S-P39).
    assert!(
        flat(&frame).contains("target dev probe failed: no usable docker CLI on this box"),
        "{frame}"
    );

    bench.key(&mut section, "p");
    let _ = requests(&bench);
    bench.reply(
        &mut section,
        &StoreReply::TargetProbed(Box::new(TargetProbeReport {
            target: dev.id,
            name: "dev".to_owned(),
            outcome: Ok(ProbedTarget {
                status: TargetStatus::Ready,
                agents_written: 2,
            }),
            login: Vec::new(),
        })),
    );
    assert!(matches!(requests(&bench)[..], [StoreRequest::Targets]));
    let frame = self::frame(&bench, &section);
    assert!(
        flat(&frame).contains("target dev probed: ready \u{b7} 2 agent rows"),
        "{frame}"
    );
    assert!(!flat(&frame).contains("probe failed"), "{frame}");
}

/// MOD-44 R1 S-P39: a probe that answers while the retire question is open leaves the
/// question on screen (the notice is where it is drawn); the outcome shows in the re-read row.
#[tokio::test]
async fn a_probe_answer_keeps_an_open_retire_question() {
    let (_, _, snapshot) = with_dev().await;
    let dev = row(&snapshot, "dev").target.clone();
    let (bench, mut section) = bench_with(&snapshot).await;
    let answers = [
        StoreReply::TargetProbed(Box::new(TargetProbeReport {
            target: dev.id,
            name: "dev".to_owned(),
            outcome: Err("no usable docker CLI on this box".to_owned()),
            login: Vec::new(),
        })),
        StoreReply::TargetProbed(Box::new(TargetProbeReport {
            target: dev.id,
            name: "dev".to_owned(),
            outcome: Ok(ProbedTarget {
                status: TargetStatus::Ready,
                agents_written: 2,
            }),
            login: Vec::new(),
        })),
        StoreReply::Failed {
            request: "probe_target",
            message: "the probe could not start".to_owned(),
        },
    ];
    for answer in &answers {
        bench.key(&mut section, "p");
        bench.key(&mut section, "d");
        let _ = requests(&bench);
        assert!(frame_has_question(&bench, &section));
        bench.reply(&mut section, answer);
        let frame = frame(&bench, &section);
        assert!(frame_has_question(&bench, &section), "{answer:?}\n{frame}");
        assert!(!frame.contains(PROBING), "{frame}");
        for outcome in ["probe failed", "probed: ready", "could not start"] {
            assert!(!flat(&frame).contains(outcome), "{frame}");
        }
        assert!(bench.key_hint(&section).contains("y retire"));
        // The question is still the one `y` answers.
        bench.key(&mut section, "n");
        assert!(!frame_has_question(&bench, &section));
        let _ = requests(&bench);
    }
}

/// MOD-44 R1 S-L2: another box's own (`local`) target is described as that box's, by name,
/// and `d` on it says so rather than calling it this machine's.
#[tokio::test]
async fn another_boxs_local_target_names_its_box() {
    let (_, _, mut snapshot) = with_dev().await;
    // A box's own target is bound to it (`box_target`); this one to another box.
    let mut other = row(&snapshot, "dev").host.clone().expect("this box");
    other.id = BoxId::new();
    other.hostname = "OTHER-BOX".to_owned();
    let local = snapshot
        .rows
        .iter_mut()
        .find(|row| row.target.kind == TargetKind::Local)
        .expect("the local target");
    local.target.box_id = Some(other.id);
    local.bound = Some(other.clone());
    local.host = Some(other);
    let name = local.target.name.clone();
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.key(&mut section, "j");
    let frame = frame(&bench, &section);
    assert!(
        flat(&frame).contains(&flat(&local_elsewhere("OTHER-BOX"))),
        "{frame}"
    );
    assert!(!flat(&frame).contains(&flat(LOCAL_NOTE)), "{frame}");
    bench.key(&mut section, "d");
    assert!(requests(&bench).is_empty());
    let frame = self::frame(&bench, &section);
    assert!(
        flat(&frame).contains(&flat(&local_elsewhere_not_retired(&name, "OTHER-BOX"))),
        "{frame}"
    );
    assert!(!flat(&frame).contains("this machine's"), "{frame}");
}

/// MOD-44 R1 S-L1: an add or a retire that applied reads as applied even when the read after
/// it failed: the list is kept, the notice says what was done, and the section reads again.
#[tokio::test]
async fn a_write_whose_read_failed_still_reads_as_applied() {
    let (_, _, snapshot) = with_dev().await;
    let (bench, mut section) = bench_with(&snapshot).await;
    let unread = |added: Option<TargetId>| {
        StoreReply::Targets(Box::new(TargetsSnapshot {
            here: None,
            host: None,
            rows: Vec::new(),
            added,
            offline: false,
            read_failed: Some("the read broke".to_owned()),
        }))
    };

    bench.key(&mut section, "d");
    bench.key(&mut section, "y");
    assert!(matches!(
        requests(&bench)[..],
        [StoreRequest::RetireTarget { .. }]
    ));
    bench.reply(&mut section, &unread(None));
    assert!(matches!(requests(&bench)[..], [StoreRequest::Targets]));
    let frame = frame(&bench, &section);
    assert!(flat(&frame).contains("retired target dev"), "{frame}");
    assert!(!frame_has_question(&bench, &section));
    assert!(!bench.key_hint(&section).contains("saving"));

    bench.key(&mut section, "n");
    type_text(&bench, &mut section, "web");
    bench.key(&mut section, "tab");
    type_text(&bench, &mut section, "img:2");
    bench.key(&mut section, "enter");
    assert!(matches!(
        requests(&bench)[..],
        [StoreRequest::AddDockerTarget { .. }]
    ));
    bench.reply(&mut section, &unread(Some(TargetId::new())));
    assert!(!section.captures_input(), "the form closed");
    assert!(matches!(requests(&bench)[..], [StoreRequest::Targets]));
    let frame = self::frame(&bench, &section);
    assert!(flat(&frame).contains("added target web"), "{frame}");
    assert!(
        flat(&frame).contains("this box local"),
        "the list is kept: {frame}"
    );
    assert!(!bench.key_hint(&section).contains("saving"));
}

/// P37: a docker target another machine runs is read only: `p` and `d` refuse with
/// `target_elsewhere`; `n` is unaffected.
#[tokio::test]
async fn another_boxs_target_is_read_only() {
    let (_, _, mut snapshot) = with_dev().await;
    let dev = snapshot
        .rows
        .iter_mut()
        .find(|row| row.target.name == "dev")
        .expect("dev");
    let mut other = dev.host.clone().expect("a host");
    other.id = BoxId::new();
    other.hostname = "OTHER-BOX".to_owned();
    dev.host = Some(other);
    let (bench, mut section) = bench_with(&snapshot).await;
    let sentence = flat(&target_elsewhere("dev", "OTHER-BOX"));
    bench.key(&mut section, "p");
    assert!(requests(&bench).is_empty());
    assert!(flat(&frame(&bench, &section)).contains(&sentence));
    bench.key(&mut section, "esc");
    bench.key(&mut section, "d");
    assert!(requests(&bench).is_empty());
    assert!(flat(&frame(&bench, &section)).contains(&sentence));
    bench.key(&mut section, "n");
    assert!(section.captures_input());
}

/// MOD-47 M3 D5: an enrolled target is read only here (its worker is another box): the row
/// reads `waiting for its worker's first probe` with no probe key, `p` is refused with the sentence
/// that says the worker probes it, `d` with the managed-by-its-worker one, and nothing is sent.
#[tokio::test]
async fn an_enrolled_row_is_read_only_and_never_probed_from_here() {
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let worker = enrol(&store, "builder").await;
    let mut snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    snapshot.added = Some(worker.target_id);
    let (bench, mut section) = bench_with(&snapshot).await;

    let shown = flat(&frame(&bench, &section));
    assert!(shown.contains("enrolled"), "{shown}");
    assert!(
        shown.contains("waiting for its worker's first probe"),
        "{shown}"
    );
    assert!(
        !shown.contains("probes it"),
        "no probe key on this row: {shown}"
    );
    assert!(
        shown.contains(&target_settings::enrolled_elsewhere(
            &worker.target_name,
            "builder"
        )),
        "{shown}"
    );

    bench.key(&mut section, "p");
    assert!(requests(&bench).is_empty());
    assert!(
        flat(&frame(&bench, &section)).contains(&flat(
            &htui_core::model::target::enrolled_probes_itself(&worker.target_name)
        )),
        "{}",
        frame(&bench, &section)
    );
    bench.key(&mut section, "d");
    assert!(requests(&bench).is_empty());
    assert!(
        flat(&frame(&bench, &section)).contains(&flat(&target_settings::enrolled_elsewhere(
            &worker.target_name,
            "builder"
        ))),
        "{}",
        frame(&bench, &section)
    );
}

/// MOD-47 M3: the add form offers docker, ssh and ssh_docker, never `enrolled` (a worker enrols
/// itself): no choice of the kind row shows the word.
#[tokio::test]
async fn the_add_form_never_offers_enrolled() {
    let (bench, mut section) = bench_with(&targets(
        serve(&Backend::memory(docker_box()), &StoreRequest::Targets).await,
    ))
    .await;
    bench.key(&mut section, "n");
    assert!(section.captures_input());
    // The form opens on its name field, where the arrows move a text cursor: `up` focuses the kind.
    bench.key(&mut section, "up");
    let mut offered = Vec::new();
    for _ in 0..4 {
        let shown = frame(&bench, &section);
        assert!(!shown.contains("enrolled"), "{shown}");
        for kind in ["docker", "ssh", "ssh_docker"] {
            // The chooser draws the current kind as `‹ kind ›`: `ssh` is no substring match of
            // `ssh_docker` here.
            if shown.contains(&format!("\u{2039} {kind} \u{203a}")) {
                offered.push(kind);
            }
        }
        bench.key(&mut section, "right");
    }
    for kind in ["docker", "ssh", "ssh_docker"] {
        assert!(
            offered.contains(&kind),
            "the form never offered {kind}: {offered:?}"
        );
    }
}

/// P37: offline the list is the mirror's; `n`, `p` and `d` refuse with the house offline
/// sentence.
#[tokio::test]
async fn offline() {
    let (_, _, mut snapshot) = with_dev().await;
    snapshot.offline = true;
    snapshot.host = None;
    for row in &mut snapshot.rows {
        row.bound = None;
        row.host = None;
        row.agents.clear();
        row.login.clear();
        if row.target.kind != TargetKind::Local {
            row.why = target_settings::OFFLINE_WHY.to_owned();
        }
    }
    let (bench, mut section) = bench_with(&snapshot).await;
    for key in ["n", "p", "d"] {
        bench.key(&mut section, key);
        assert!(requests(&bench).is_empty(), "{key}");
        assert!(!section.captures_input(), "{key}");
        assert!(
            flat(&frame(&bench, &section)).contains(&flat(DATABASE_UNREACHABLE)),
            "{key}: {}",
            frame(&bench, &section)
        );
    }
    let frame = frame(&bench, &section);
    assert!(flat(&frame).contains("dev docker offline"), "{frame}");
    assert!(
        flat(&frame).contains(&format!("container {NO_CONTAINER}")),
        "{frame}"
    );
    assert!(!bench.key_hint(&section).contains("probe"));
    snap("offline", &frame);
}

/// The product's wiring at 80 columns: the section over the demo store's worker, an add that
/// goes through it and lists the new row.
#[tokio::test]
async fn demo_80() {
    let mut harness = Harness::over(docker_box())
        .with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
            TargetsSection::new(),
        )])))
        .size(80, 24);
    harness.settle().await;
    harness.key("n");
    for c in "dev".chars() {
        harness.key(&c.to_string());
    }
    harness.key("tab");
    for c in "img:1".chars() {
        harness.key(&c.to_string());
    }
    harness.key("enter");
    harness.settle().await;
    let frame = harness.render();
    assert!(frame.contains("added target dev"), "{frame}");
    assert!(frame.contains("dev  docker  unprepared"), "{frame}");
    insta::with_settings!({ filters => FILTERS.to_vec() }, {
        insta::assert_snapshot!("demo_80", frame);
    });

    // Retire through the worker: the row goes.
    harness.key("d");
    harness.key("y");
    harness.settle().await;
    let frame = harness.render();
    assert!(!frame.contains("dev  docker"), "{frame}");
    assert!(frame.contains("retired target dev"), "{frame}");
}

// -----------------------------------------------------------------------------------------
// MOD-131 M4 P60: the agents list, the install question and the stream
// -----------------------------------------------------------------------------------------

/// `devbox` bound and probed with the first demo agent not logged in, read again, and the
/// section on it: the world every agents-list case starts from.
async fn probed_devbox() -> (TargetsSnapshot, SectionBench, TargetsSection) {
    let (store, backend, snapshot) = with_devbox().await;
    let agent = demo_data().agents[0].clone();
    probe_devbox(&store, &snapshot, &agent).await;
    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    let (bench, section) = bench_on(&snapshot, "devbox").await;
    (snapshot, bench, section)
}

/// The place in `devbox`'s list of the first agent that does (`true`) or does not declare an
/// in-app source, and that agent.
fn agent_where(snapshot: &TargetsSnapshot, installable: bool) -> (usize, TargetAgent) {
    row(snapshot, "devbox")
        .agents
        .iter()
        .enumerate()
        .find(|(_, agent)| agent.installable == installable)
        .map(|(at, agent)| (at, agent.clone()))
        .expect("the seeds hold an agent of each kind")
}

/// `a`, then `j` down to row `at`; whatever that sent is drained.
fn open_at(bench: &SectionBench, section: &mut TargetsSection, at: usize) {
    assert_eq!(bench.key(section, "a"), Handled::Consumed);
    for _ in 0..at {
        bench.key(section, "j");
    }
    let _ = bench.drained();
}

/// A plan of `agent` on `target`, as the worker's pre-flight answers it: every value made up.
fn target_plan(target: &TargetRow, agent: &TargetAgent) -> TargetInstallPlan {
    let root = PathBuf::from("/home/ci/.local/share/htui/agents");
    TargetInstallPlan {
        target: target.target.id,
        target_name: target.target.name.clone(),
        place: "dev.example".to_owned(),
        home: PathBuf::from("/home/ci"),
        plan: InstallPlan {
            agent_id: agent.id,
            agent_name: agent.name.clone(),
            tool: "demo_server".to_owned(),
            registry_id: "demo-acp".to_owned(),
            registry_name: "Demo".to_owned(),
            version: "1.2.3".to_owned(),
            platform: "linux-x86_64".to_owned(),
            archive_url: "http://127.0.0.1:1/archive.zip".to_owned(),
            format: ArchiveFormat::Zip,
            content_length: Some(4 * 1024 * 1024),
            sha256: Some("ab".repeat(32)),
            cmd: "./demo_server".to_owned(),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            license: Some("proprietary".to_owned()),
            license_url: None,
            install_dir: root.join("demo-acp/1.2.3"),
            root,
            existing_versions: Vec::new(),
            available_bytes: Some(64 * 1024 * 1024),
            need_bytes: Some(16 * 1024 * 1024),
            args_differ: false,
            consent: None,
            recorded: None,
            registry_cached_age_secs: None,
            planned_at: DateTime::<Utc>::UNIX_EPOCH,
        },
    }
}

/// The frame `plan` arrives in.
fn plan_frame(plan: &TargetInstallPlan) -> StoreReply {
    StoreReply::Install(InstallFrame::TargetPlan(Box::new(plan.clone())))
}

/// The end of `plan`'s install: promoted there, and the re-probe found it not logged in.
fn installed(plan: &TargetInstallPlan) -> TargetInstallDone {
    TargetInstallDone {
        target: plan.target,
        target_name: plan.target_name.clone(),
        agent_name: plan.plan.agent_name.clone(),
        remote: RemoteInstallOutcome::Installed {
            record: InstallRecord {
                sha256: "ab".repeat(32),
                published: true,
                archive: plan.plan.archive_url.clone(),
                platform: plan.plan.platform.clone(),
                installed_at: DateTime::<Utc>::UNIX_EPOCH,
            },
            version: plan.plan.version.clone(),
            dir: plan.plan.install_dir.clone(),
            status: ProbeStatus::Unauthenticated,
            removed_versions: Vec::new(),
            digest_changed: false,
        },
        verdict: Ok(Some(ProbeStatus::Unauthenticated)),
    }
}

/// The by-hand steps a plan that failed on the network leaves.
fn manual_steps() -> ManualSteps {
    ManualSteps {
        registry_url: "https://example.invalid/registry.json".to_owned(),
        id: "demo-acp".to_owned(),
        platform: "linux-x86_64".to_owned(),
        version: Some("1.2.3".to_owned()),
        unpack_into: PathBuf::from("/home/ci/.local/share/htui/agents/demo-acp/1.2.3"),
        cmd: Some("./demo_server".to_owned()),
        override_key: "HTUI_TOOL_DEMO_SERVER".to_owned(),
    }
}

/// `i` on the installable row, its plan, and `y`: an install of it running; returns the plan.
fn run_install(
    snapshot: &TargetsSnapshot,
    bench: &SectionBench,
    section: &mut TargetsSection,
) -> TargetInstallPlan {
    let (at, agent) = agent_where(snapshot, true);
    open_at(bench, section, at);
    bench.key(section, "i");
    let plan = target_plan(row(snapshot, "devbox"), &agent);
    bench.reply(section, &plan_frame(&plan));
    bench.key(section, "y");
    let _ = bench.drained();
    plan
}

/// P60: `a` on a bound ssh target lists every enabled agent: its name, the bound box's status
/// (a dash before a probe wrote one) and whether it installs in-app. It sends nothing, and
/// `Esc` goes back to the target's detail.
#[tokio::test]
async fn agents_list() {
    let (snapshot, bench, mut section) = probed_devbox().await;
    assert!(bench.key_hint(&section).contains("a agents"));
    assert_eq!(bench.key(&mut section, "a"), Handled::Consumed);
    assert!(requests(&bench).is_empty());
    let frame = frame(&bench, &section);
    let flat = flat(&frame);
    assert!(
        flat.contains(&format!("{AGENTS_TITLE} on target devbox")),
        "{frame}"
    );
    let devbox = row(&snapshot, "devbox");
    assert!(devbox.agents.len() > 2, "{:?}", devbox.agents);
    for agent in &devbox.agents {
        let status = agent.status.map_or("\u{2014}", |status| status.as_str());
        let source = if agent.installable {
            INSTALLABLE
        } else {
            NO_INSTALL_SOURCE
        };
        assert!(
            flat.contains(&format!("{} {status} {source}", agent.name)),
            "{}: {frame}",
            agent.name
        );
    }
    let hint = bench.key_hint(&section);
    assert!(hint.contains("i install"), "{hint}");
    assert!(hint.contains("back"), "{hint}");
    snap("agents_list", &frame);

    assert_eq!(bench.key(&mut section, "esc"), Handled::Consumed);
    let frame = self::frame(&bench, &section);
    assert!(!listing(&frame), "{frame}");
    assert!(self::flat(&frame).contains("host dev.example"), "{frame}");
}

/// P52, P60: `a` opens the list on a bound ssh or ssh_docker target only, and says why
/// anywhere else with the worker's own sentences: a docker target's names MOD-185, the local
/// one's Settings › Agents, and an unbound one is not bound yet. Nothing is sent.
#[tokio::test]
async fn a_opens_the_list_on_a_bound_ssh_or_ssh_docker_target_only() {
    let (_, _, snapshot) = with_dev().await;
    let (bench, mut section) = bench_on(&snapshot, "dev").await;
    assert!(!bench.key_hint(&section).contains("agents"));
    bench.key(&mut section, "a");
    let frame = frame(&bench, &section);
    assert!(
        flat(&frame).contains(&flat(&target_install_kind_refused(
            "dev",
            TargetKind::Docker
        ))),
        "{frame}"
    );
    assert!(frame.contains("MOD-185"), "{frame}");
    assert!(!listing(&frame), "{frame}");
    assert!(requests(&bench).is_empty());

    let (bench, mut section) = bench_on(&snapshot, LOCAL_TARGET_NAME).await;
    bench.key(&mut section, "a");
    assert!(
        flat(&frame_of(&bench, &section)).contains(&flat(&target_install_kind_refused(
            LOCAL_TARGET_NAME,
            TargetKind::Local
        ))),
    );
    assert!(requests(&bench).is_empty());

    let (_, _, snapshot) = with_devbox().await;
    let (bench, mut section) = bench_on(&snapshot, "devbox").await;
    bench.key(&mut section, "a");
    let frame = frame_of(&bench, &section);
    assert!(
        flat(&frame).contains(&flat(&target_not_bound("devbox"))),
        "{frame}"
    );
    assert!(!listing(&frame), "{frame}");

    // A bound ssh_docker target opens it.
    let (store, backend, snapshot) = with_remote_dev().await;
    let agent = demo_data().agents[0].clone();
    probe_remote_dev(&store, &snapshot, &agent).await;
    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    let (bench, mut section) = bench_on(&snapshot, "remote-dev").await;
    assert!(bench.key_hint(&section).contains("a agents"));
    bench.key(&mut section, "a");
    let frame = frame_of(&bench, &section);
    assert!(
        flat(&frame).contains(&format!("{AGENTS_TITLE} on target remote-dev")),
        "{frame}"
    );
    assert!(
        flat(&frame).contains(&format!("{} unauthenticated", agent.name)),
        "{frame}"
    );
}

/// Whether `frame` shows a target's agents list (its header).
fn listing(frame: &str) -> bool {
    flat(frame).contains(&format!("{AGENTS_TITLE} on target"))
}

/// The section's frame at [`WIDTH`] (a name the cases that shadow `frame` can still call).
fn frame_of(bench: &SectionBench, section: &TargetsSection) -> String {
    frame(bench, section)
}

/// P60: `i` plans the highlighted row on this target; the plan's frame opens the question
/// with `TargetInstallPlan::consent_lines`; `y` sends the plan back unchanged; the progress
/// cell follows the frames; `x` cancels; `TargetDone` says the notice and reads again.
#[tokio::test]
async fn i_plans_y_confirms_the_plan_shown_and_done_reads_again() {
    let (snapshot, bench, mut section) = probed_devbox().await;
    let devbox = row(&snapshot, "devbox").clone();
    let (at, agent) = agent_where(&snapshot, true);
    open_at(&bench, &mut section, at);

    assert_eq!(bench.key(&mut section, "i"), Handled::Consumed);
    match &requests(&bench)[..] {
        [StoreRequest::TargetInstallPlan { target, agent_id }] => {
            assert_eq!(*target, devbox.target.id);
            assert_eq!(*agent_id, agent.id);
        }
        other => panic!("one plan request: {other:?}"),
    }
    assert!(flat(&frame(&bench, &section)).contains(&format!("{} ", agent.name)));
    assert!(frame(&bench, &section).contains("planning\u{2026}"));
    // A second `i` while it plans sends nothing.
    bench.key(&mut section, "i");
    assert!(requests(&bench).is_empty());

    let plan = target_plan(&devbox, &agent);
    bench.reply(&mut section, &plan_frame(&plan));
    let frame = frame(&bench, &section);
    let flat = flat(&frame);
    for line in plan.consent_lines() {
        assert!(flat.contains(&self::flat(&line)), "{line}: {frame}");
    }
    let hint = bench.key_hint(&section);
    assert!(hint.contains("y install"), "{hint}");
    snap("agents_consent", &frame);
    // The list under the question does not move.
    assert_eq!(bench.key(&mut section, "j"), Handled::Consumed);
    assert!(requests(&bench).is_empty());

    assert_eq!(bench.key(&mut section, "y"), Handled::Consumed);
    match &requests(&bench)[..] {
        [StoreRequest::TargetInstallConfirm { plan: sent }] => assert_eq!(**sent, plan),
        other => panic!("one confirm: {other:?}"),
    }
    // What production sends for the upload: one frame, nothing done yet.
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Progress {
            phase: InstallPhase::Uploading,
            done: 0,
            total: Some(4 * 1024 * 1024),
        }),
    );
    let frame = self::frame(&bench, &section);
    assert!(frame.contains("uploading\u{2026}"), "{frame}");
    assert!(
        !self::flat(&frame).contains("license"),
        "the question closed: {frame}"
    );
    assert!(bench.key_hint(&section).contains("x cancel"));
    snap("agents_running", &frame);

    assert_eq!(bench.key(&mut section, "x"), Handled::Consumed);
    assert!(matches!(
        requests(&bench)[..],
        [StoreRequest::InstallCancel]
    ));
    bench.reply(&mut section, &StoreReply::Install(InstallFrame::Cancelling));
    assert!(self::frame(&bench, &section).contains("cancelling\u{2026}"));

    let done = installed(&plan);
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::TargetDone(Box::new(done.clone()))),
    );
    assert!(matches!(requests(&bench)[..], [StoreRequest::Targets]));
    // The re-read: the target as the re-probe recorded it.
    let mut reread = snapshot.clone();
    reread
        .rows
        .iter_mut()
        .find(|row| row.target.id == devbox.target.id)
        .and_then(|row| row.agents.iter_mut().find(|row| row.id == agent.id))
        .expect("the installed agent is listed")
        .status = Some(ProbeStatus::Unauthenticated);
    bench.reply(&mut section, &StoreReply::Targets(Box::new(reread)));
    let frame = self::frame(&bench, &section);
    assert!(
        self::flat(&frame).contains(&self::flat(&done.notice())),
        "{frame}"
    );
    assert!(
        self::flat(&frame).contains(&format!("{} unauthenticated {INSTALLABLE}", agent.name)),
        "the re-probed row: {frame}"
    );
    assert!(!frame.contains("cancelling"), "{frame}");
    snap("agents_done", &frame);
}

/// P60: `n` and `Esc` decline the question: `install declined`, nothing is sent, and `i`
/// plans again.
#[tokio::test]
async fn n_or_esc_declines_the_question() {
    for answer in ["n", "esc"] {
        let (snapshot, bench, mut section) = probed_devbox().await;
        let (at, agent) = agent_where(&snapshot, true);
        open_at(&bench, &mut section, at);
        bench.key(&mut section, "i");
        let plan = target_plan(row(&snapshot, "devbox"), &agent);
        bench.reply(&mut section, &plan_frame(&plan));
        let _ = bench.drained();
        assert_eq!(bench.key(&mut section, answer), Handled::Consumed);
        assert!(requests(&bench).is_empty(), "{answer}");
        let frame = frame(&bench, &section);
        assert!(frame.contains("install declined"), "{answer}: {frame}");
        assert!(!flat(&frame).contains("license"), "{answer}: {frame}");
        assert!(listing(&frame), "the list stays: {frame}");
        bench.key(&mut section, "i");
        assert!(matches!(
            requests(&bench)[..],
            [StoreRequest::TargetInstallPlan { .. }]
        ));
    }
}

/// P52, P60: `i` on a row that declares no source says MOD-20's sentence and sends nothing;
/// `p` while an install runs says the worker's own refusal, as does a second `i`.
#[tokio::test]
async fn i_without_a_source_and_p_while_installing_are_refused_here() {
    let (snapshot, bench, mut section) = probed_devbox().await;
    let (at, agent) = agent_where(&snapshot, false);
    open_at(&bench, &mut section, at);
    bench.key(&mut section, "i");
    assert!(requests(&bench).is_empty());
    let said = PlanError::NoSource {
        agent: agent.name.clone(),
    }
    .to_string();
    assert!(flat(&frame(&bench, &section)).contains(&flat(&said)));

    let (snapshot, bench, mut section) = probed_devbox().await;
    run_install(&snapshot, &bench, &mut section);
    bench.key(&mut section, "esc");
    bench.key(&mut section, "p");
    assert!(requests(&bench).is_empty());
    assert!(flat(&frame(&bench, &section)).contains(&flat(TARGET_INSTALL_RUNNING)));
    // Out of the list, the hint still says an install runs, and `x` still stops it.
    assert!(bench.key_hint(&section).contains("installing\u{2026}"));
    bench.key(&mut section, "x");
    assert!(matches!(
        requests(&bench)[..],
        [StoreRequest::InstallCancel]
    ));
}

/// P60: a plan that failed on the network leaves MOD-20's by-hand steps under the list;
/// `Esc` closes them.
#[tokio::test]
async fn a_plan_that_failed_on_the_network_shows_the_manual_steps() {
    let (snapshot, bench, mut section) = probed_devbox().await;
    let (at, _) = agent_where(&snapshot, true);
    open_at(&bench, &mut section, at);
    bench.key(&mut section, "i");
    let _ = bench.drained();
    let steps = manual_steps();
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Failed {
            message: "the registry could not be read".to_owned(),
            manual: Some(Box::new(steps.clone())),
        }),
    );
    let frame = frame(&bench, &section);
    let flat = flat(&frame);
    assert!(flat.contains("the registry could not be read"), "{frame}");
    // R12: `HTUI_TOOL_…` names this box's environment, which a remote target never reads.
    for line in steps.lines() {
        if line.starts_with("or: ") {
            assert!(!flat.contains(&self::flat(&line)), "{line}: {frame}");
        } else {
            assert!(flat.contains(&self::flat(&line)), "{line}: {frame}");
        }
    }
    assert!(!frame.contains("HTUI_TOOL_"), "{frame}");
    // Every line of the pane, wrapped ones included, keeps the list's one-column gutter
    // (column 29, after the targets list), which only the cursor's bar draws in.
    for line in frame.lines() {
        if let Some(cell) = line.chars().nth(29) {
            assert!(
                cell == ' ' || cell == '\u{258c}',
                "the gutter: {line:?}\n{frame}"
            );
        }
    }
    assert!(!frame.contains("planning"), "{frame}");
    snap("agents_manual", &frame);

    bench.key(&mut section, "esc");
    bench.key(&mut section, "a");
    let frame = self::frame(&bench, &section);
    assert!(listing(&frame), "{frame}");
    assert!(!frame.contains("could not be read"), "{frame}");
}

/// R1: a `Failed` that ends a running install may follow a re-probe (the verb had started):
/// the notice says it and the section reads the targets again.
#[tokio::test]
async fn a_failed_install_says_it_and_reads_again() {
    let (snapshot, bench, mut section) = probed_devbox().await;
    run_install(&snapshot, &bench, &mut section);
    let message = "on devbox: the disk filled up \u{b7} the re-probe reads agy ready";
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Failed {
            message: message.to_owned(),
            manual: None,
        }),
    );
    assert!(matches!(requests(&bench)[..], [StoreRequest::Targets]));
    let frame = frame(&bench, &section);
    assert!(flat(&frame).contains(&flat(message)), "{frame}");
    assert!(!bench.key_hint(&section).contains("x cancel"));
}

/// An agent install's plan and a code tool install's: frames of streams Targets never asked for.
fn foreign_frames(plan: &TargetInstallPlan) -> Vec<StoreReply> {
    let tool = ToolPlan {
        key: "faketool".to_owned(),
        probe: "faketool".to_owned(),
        action: ToolAction::Install,
        installed: None,
        latest: "1.2.0".to_owned(),
        platform: "linux-x86_64".to_owned(),
        route: ToolRoute::Manager {
            manager: Manager::Mise,
            program: PathBuf::from("/usr/local/bin/mise"),
            steps: Vec::new(),
            version: Some("1.2.0".to_owned()),
            index_digest: None,
        },
        license: None,
        license_url: None,
        consent: None,
        planned_at: DateTime::<Utc>::UNIX_EPOCH,
    };
    vec![
        StoreReply::Install(InstallFrame::Plan(Box::new(plan.plan.clone()))),
        StoreReply::Install(InstallFrame::ToolPlan(Box::new(tool))),
        StoreReply::Install(InstallFrame::Progress {
            phase: InstallPhase::Downloading,
            done: 10,
            total: Some(100),
        }),
        StoreReply::Install(InstallFrame::Cancelling),
        StoreReply::Install(InstallFrame::Failed {
            message: "another install failed".to_owned(),
            manual: None,
        }),
        StoreReply::Install(InstallFrame::Failed {
            message: "another registry could not be read".to_owned(),
            manual: Some(Box::new(manual_steps())),
        }),
        StoreReply::Install(InstallFrame::Cancelled),
        // A cancel Targets did not send, refused with nothing to stop.
        StoreReply::Failed {
            request: "install_cancel",
            message: "no install is running".to_owned(),
        },
    ]
}

/// P60, MOD-179 M2-D4: an agent's or a code tool's install frames, and a refused cancel
/// Targets did not send, leave Targets alone: idle, with the question open, or with the manual
/// steps on screen. A target plan Targets did not ask for is not taken either.
#[tokio::test]
async fn another_installs_frames_leave_targets_alone() {
    // Idle, over the list.
    let (snapshot, bench, mut section) = probed_devbox().await;
    let (at, agent) = agent_where(&snapshot, true);
    let plan = target_plan(row(&snapshot, "devbox"), &agent);
    open_at(&bench, &mut section, at);
    let before = frame(&bench, &section);
    let mut frames = foreign_frames(&plan);
    frames.push(plan_frame(&plan));
    for reply in &frames {
        bench.reply(&mut section, reply);
    }
    assert_eq!(frame(&bench, &section), before);
    assert!(requests(&bench).is_empty());

    // Pending: the question stays, and `y` still confirms it.
    bench.key(&mut section, "i");
    bench.reply(&mut section, &plan_frame(&plan));
    let _ = bench.drained();
    let before = frame(&bench, &section);
    for reply in foreign_frames(&plan) {
        bench.reply(&mut section, &reply);
    }
    assert_eq!(frame(&bench, &section), before);
    assert!(requests(&bench).is_empty());
    bench.key(&mut section, "y");
    assert!(matches!(
        requests(&bench)[..],
        [StoreRequest::TargetInstallConfirm { .. }]
    ));

    // Manual: the steps stay.
    let (snapshot, bench, mut section) = probed_devbox().await;
    open_at(&bench, &mut section, at);
    bench.key(&mut section, "i");
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Failed {
            message: "the registry could not be read".to_owned(),
            manual: Some(Box::new(manual_steps())),
        }),
    );
    let _ = bench.drained();
    let before = frame(&bench, &section);
    for reply in foreign_frames(&target_plan(row(&snapshot, "devbox"), &agent)) {
        bench.reply(&mut section, &reply);
    }
    assert_eq!(frame(&bench, &section), before);
    assert!(requests(&bench).is_empty());
}

/// P60, MOD-179 R1a L5: a refused cancel while Targets' own install runs ends its stream, and
/// `i` plans again.
#[tokio::test]
async fn a_refused_cancel_ends_this_sections_own_stream() {
    let (snapshot, bench, mut section) = probed_devbox().await;
    run_install(&snapshot, &bench, &mut section);
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Progress {
            phase: InstallPhase::Downloading,
            done: 10,
            total: Some(100),
        }),
    );
    assert!(frame(&bench, &section).contains("downloading 10%"));
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "install_cancel",
            message: "no install is running".to_owned(),
        },
    );
    assert!(!frame(&bench, &section).contains("downloading"));
    bench.key(&mut section, "i");
    assert!(matches!(
        requests(&bench)[..],
        [StoreRequest::TargetInstallPlan { .. }]
    ));
}

/// P60: a rebound `[settings.targets]` moves the agents, install and cancel keys.
#[tokio::test]
async fn rebound_agents_install_and_cancel_keys_move() {
    let (snapshot, _, _) = probed_devbox().await;
    let keys = htui::keys::load_str(
        "version = 2\n[settings.targets]\nagents = [\"A\"]\ninstall = [\"I\"]\ncancel = [\"X\"]\n",
    )
    .expect("the file loads");
    let bench = SectionBench::new().await.with_keys(keys);
    let mut snapshot = snapshot.clone();
    snapshot.added = Some(row(&snapshot, "devbox").target.id);
    let mut section = TargetsSection::new();
    bench.reply(
        &mut section,
        &StoreReply::Targets(Box::new(snapshot.clone())),
    );
    let _ = bench.drained();
    assert_eq!(bench.key(&mut section, "a"), Handled::Pass);
    assert!(!listing(&frame(&bench, &section)));
    bench.key(&mut section, "A");
    assert!(listing(&frame(&bench, &section)));
    let (at, _) = agent_where(&snapshot, true);
    for _ in 0..at {
        bench.key(&mut section, "j");
    }
    bench.key(&mut section, "i");
    assert!(requests(&bench).is_empty());
    bench.key(&mut section, "I");
    assert!(matches!(
        requests(&bench)[..],
        [StoreRequest::TargetInstallPlan { .. }]
    ));
    bench.key(&mut section, "x");
    assert!(requests(&bench).is_empty());
    bench.key(&mut section, "X");
    assert!(matches!(
        requests(&bench)[..],
        [StoreRequest::InstallCancel]
    ));
}
