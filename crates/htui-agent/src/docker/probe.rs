//! The probe of a docker target from this box (MOD-44 plan P4, P12, P13, P14).
//!
//! [`probe_target`] starts a probe container from the target's image with this box's `htui`
//! mounted at [`HELPER_PATH`], runs `htui child-probe` in it and reads its
//! [`ChildProbeReport`]; [`record_probe`] writes what it found. The probe container is removed on
//! every path, a cancelled probe included.
//!
//! The request, the answer, the login hint and [`record_probe`] serve both target kinds: the ssh
//! twin of [`probe_target`] is [`crate::ssh::probe::probe_target`] (MOD-131 plan P8).
//!
//! Each probe names its container apart ([`probe_container`]: a random suffix after
//! [`probe_name`]), so two processes probing one target never remove each other's container
//! (MOD-44 R1 S-M2). No sweep removes a probe container: one left by a killed process carries
//! the `htui.box`, `htui.role=probe` and `htui.target` labels and is removed by hand.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use htui_core::model::{
    Agent, AgentBox, AgentId, BoxId, Target, TargetBinding, TargetId, TargetProbe,
    TargetProbeOutcome, image_digest_well_formed, target_not_bound,
};
use htui_core::store::{StoreError, WriteStore};

use super::channel::DockerChannel;
use super::cli::DockerCli;
use super::container::{
    Bind, ContainerSpec, DOCKER_TIMEOUT, DockerHost, DockerLocator, HostUser, Started, failure,
    login_command, says_no_such,
};
use super::{
    HELPER_PATH, HOME_DIR, LABEL_BOX, LABEL_ROLE, LABEL_TARGET, ROLE_PROBE, docker_failed,
    escape_controls, helper_cannot_run, home_volume, not_linux, probe_name,
    probe_output_unreadable,
};
use crate::box_probe::child::{
    CHILD_PROBE_PROTOCOL, ChildAgentOutcome, ChildProbeInput, ChildProbeReport, check_report,
};
use crate::probe::ProbeStatus;
use crate::target_channel::{
    ChannelError, ExecOutput, ExecSpec, StdinFrom, StdoutTo, TargetChannel,
};

/// How long `htui child-probe` may run inside the probe container (plan P13).
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// How long pulling an image that is absent from this box may take (plan P4).
pub const PULL_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// The most bytes `htui child-probe` may print (plan P13).
pub const PROBE_OUTPUT_CAP: u64 = 4 * 1024 * 1024;

/// What one probe of a docker or ssh target needs.
#[derive(Debug, Clone)]
pub struct ProbeRequest<'a> {
    /// The target, bound to its box: a docker target's container box, an ssh target's remote
    /// box.
    pub binding: &'a TargetBinding,
    /// The stored `box_probe_spec` overlay, if any.
    pub spec_overlay: Option<serde_json::Value>,
    /// The enabled registry rows.
    pub agents: Vec<Agent>,
    /// The target's box's existing `agent_box` rows.
    pub existing: Vec<AgentBox>,
    /// A directory on this box for the child's input and output files (and an ssh probe's
    /// forwarding check); created when absent.
    pub scratch: PathBuf,
    /// What the child stamps every row and the box probe with.
    pub now: DateTime<Utc>,
}

/// A probe that answered: the image it ran in, if any, and the child's report.
#[derive(Debug, Clone, PartialEq)]
pub struct ChildProbe {
    /// The image ID a docker probe ran in: `sha256:` and 64 hex (plan P4); `None` for an ssh
    /// target, which runs in no image (MOD-131 plan P8).
    pub image_digest: Option<String>,
    /// What `htui child-probe` printed.
    pub report: ChildProbeReport,
}

/// An agent the probe found installed on the target but not logged in, and how a person logs it
/// in (plan P14; MOD-131 plan P11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginHint {
    /// The agent.
    pub agent: AgentId,
    /// Its registry name, quoted to a person.
    pub agent_name: String,
    /// The command that opens a shell where the agent runs: in the image over the target's home
    /// volume, or on an ssh target's remote.
    pub command: String,
}

/// What [`record_probe`] wrote.
#[derive(Debug, Clone, PartialEq)]
pub struct TargetProbeSummary {
    /// The target as written.
    pub target: Target,
    /// How many `agent_box` rows were written on the target's box.
    pub agents_written: usize,
    /// The agents to log in, from the rows written.
    pub login: Vec<LoginHint>,
}

/// Probes `req.binding`'s target from this box (plan P13) under [`PROBE_TIMEOUT`].
///
/// # Errors
/// The sentence of the step that failed; see [`probe_target_within`].
pub async fn probe_target(host: &DockerHost, req: &ProbeRequest<'_>) -> Result<ChildProbe, String> {
    probe_target_within(host, req, PROBE_TIMEOUT).await
}

/// [`probe_target`] with `timeout` for `htui child-probe`, in plan P13's order:
///
/// 1. the image ID (`image inspect`), after a `pull` only when the image is absent here;
/// 2. the target's home volume;
/// 3. the probe container, named by [`probe_container`], as a run's is made but without a run
///    volume, working in [`HOME_DIR`], and its root `chown`;
/// 4. `htui --version` through the helper, which shows a helper that cannot run in the image;
/// 5. `htui child-probe`, its input from a scratch file and its report to another;
/// 6. a report whose tools lack `git` is refused;
/// 7. `rm -f` of the probe container, on every path once a docker call was made. A probe whose
///    future is dropped removes it from a spawned task.
///
/// # Errors
/// [`target_not_bound`] or [`no_image`](super::no_image) before any docker call;
/// [`helper_cannot_run`], [`image_lacks_git`](super::image_lacks_git),
/// [`probe_output_unreadable`], [`not_linux`] for a report of another OS, docker's own failures
/// and the channel's, as sentences.
pub async fn probe_target_within(
    host: &DockerHost,
    req: &ProbeRequest<'_>,
    timeout: Duration,
) -> Result<ChildProbe, String> {
    let target = &req.binding.target;
    let child = target
        .box_id
        .ok_or_else(|| target_not_bound(&target.name))?;
    let image = DockerLocator::of(target)?.image;
    let name = probe_container(target.id);
    let removal = Removal::new(host.cli().clone(), name.clone());
    let result = probe_in(host, req, child, &image, &name, timeout).await;
    removal.remove().await;
    result
}

/// One probe's container (MOD-44 R1 S-M2): [`probe_name`], `-`, and 12 random hex digits of its
/// own.
#[must_use]
pub fn probe_container(target: TargetId) -> String {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    format!("{}-{}", probe_name(target), &nonce[..12])
}

/// Steps 1 to 6 of [`probe_target_within`].
async fn probe_in(
    host: &DockerHost,
    req: &ProbeRequest<'_>,
    child: BoxId,
    image: &str,
    name: &str,
    timeout: Duration,
) -> Result<ChildProbe, String> {
    let target = &req.binding.target;
    let digest = image_id(host.cli(), image).await?;
    let channel = start_helper_container(host, target.id, &digest, name, ROLE_PROBE).await?;
    helper_runs(&channel, HELPER_PATH, DOCKER_TIMEOUT, &|line| {
        helper_cannot_run(image, line)
    })
    .await?;
    let report = child_probe(
        &channel,
        HELPER_PATH,
        req,
        child,
        timeout,
        &probe_output_unreadable,
    )
    .await?;
    check_report(
        &report,
        child,
        &format!("image {image}"),
        &not_linux(),
        &probe_output_unreadable,
    )?;
    Ok(ChildProbe {
        image_digest: Some(digest),
        report,
    })
}

/// `target`'s home volume, then the helper container `name` from the image `image_id` (plan P13
/// step 3; MOD-131 M4 P57): labelled with `host`'s box, `role` and the target, the home volume
/// at [`HOME_DIR`], `host`'s helper bound read-only at [`HELPER_PATH`], working in [`HOME_DIR`]
/// and its volume roots handed to `host`'s user. Answers the channel into it, every exec in
/// [`HOME_DIR`].
///
/// The probe container ([`ROLE_PROBE`]) and an install site's container
/// ([`ROLE_INSTALL`](super::ROLE_INSTALL)) are both made here; the caller owns its removal
/// ([`Removal`]), armed before this is called.
///
/// # Errors
/// Docker's failure, as a sentence; a name already in use is docker's own sentence.
pub(crate) async fn start_helper_container(
    host: &DockerHost,
    target: TargetId,
    image_id: &str,
    name: &str,
    role: &str,
) -> Result<DockerChannel, String> {
    host.ensure_home(target).await?;
    let spec = ContainerSpec {
        name: name.to_owned(),
        labels: vec![
            (LABEL_BOX.to_owned(), host.box_id().to_string()),
            (LABEL_ROLE.to_owned(), role.to_owned()),
            (LABEL_TARGET.to_owned(), target.to_string()),
        ],
        image: image_id.to_owned(),
        volumes: vec![(home_volume(target), HOME_DIR.to_owned())],
        binds: vec![Bind {
            source: host.helper().to_path_buf(),
            target: HELPER_PATH.to_owned(),
            read_only: true,
        }],
        workdir: HOME_DIR.to_owned(),
    };
    if let Started::NameInUse(err) = host.start_container(&spec).await? {
        return Err(err);
    }
    Ok(DockerChannel::new(
        host.cli().clone(),
        name.to_owned(),
        HOME_DIR.to_owned(),
    ))
}

/// `image`'s ID, pulling it first only when it is absent from this box (plan P4).
pub(crate) async fn image_id(cli: &DockerCli, image: &str) -> Result<String, String> {
    let id = match inspect_image(cli, image).await? {
        Some(id) => id,
        None => {
            let argv = vec!["pull".to_owned(), image.to_owned()];
            let out = call(cli, "pull", argv, PULL_TIMEOUT).await?;
            if !out.ok() {
                return Err(failure("pull", &out, ""));
            }
            inspect_image(cli, image).await?.ok_or_else(|| {
                docker_failed(
                    "image inspect",
                    &format!(
                        "no image {} on this box after it was pulled",
                        escape_controls(image)
                    ),
                )
            })?
        }
    };
    if image_digest_well_formed(&id) {
        Ok(id)
    } else {
        Err(docker_failed(
            "image inspect",
            &format!(
                "the image ID {} is not sha256: and 64 lowercase hex",
                escape_controls(&id)
            ),
        ))
    }
}

/// `image inspect --format {{.Id}} <image>`: `None` when no such image is here.
async fn inspect_image(cli: &DockerCli, image: &str) -> Result<Option<String>, String> {
    let argv = ["image", "inspect", "--format", "{{.Id}}", image].map(str::to_owned);
    let out = call(cli, "image inspect", argv.into(), DOCKER_TIMEOUT).await?;
    if out.ok() {
        return Ok(Some(out.stdout.trim().to_owned()));
    }
    if says_no_such(&out.stderr, "image") {
        return Ok(None);
    }
    Err(failure("image inspect", &out, ""))
}

/// `rm -f <name>`; a container that is already gone counts as removed.
async fn remove_container(cli: &DockerCli, name: &str) -> Result<(), String> {
    let argv = vec!["rm".to_owned(), "-f".to_owned(), name.to_owned()];
    let out = call(cli, "rm", argv, DOCKER_TIMEOUT).await?;
    if out.ok() || says_no_such(&out.stderr, "container") {
        Ok(())
    } else {
        Err(failure("rm", &out, name))
    }
}

/// `<helper> --version` through `channel` under `timeout`, both kinds' check that the helper
/// runs there. A helper the target's loader cannot start (another libc) fails here with its own
/// last line, worded by `cannot_run`.
pub(crate) async fn helper_runs<C: TargetChannel + ?Sized>(
    channel: &C,
    helper: &str,
    timeout: Duration,
    cannot_run: &(dyn Fn(&str) -> String + Sync),
) -> Result<(), String> {
    let spec = ExecSpec {
        verb: "htui --version",
        argv: vec![helper.to_owned(), "--version".to_owned()],
        stdin: StdinFrom::Null,
        stdout: StdoutTo::Tail,
        timeout,
    };
    match channel.exec(&spec).await {
        Ok(out) if out.ok() => Ok(()),
        Ok(out) => Err(cannot_run(&last_line(&out))),
        Err(ChannelError::Spawn(said)) => Err(cannot_run(&said)),
        Err(err) => Err(err.to_string()),
    }
}

/// `<helper> child-probe` through `channel`, both kinds' step: its input from a scratch file
/// and its report to another, both removed after. A report that cannot be read is worded by
/// `unreadable`.
pub(crate) async fn child_probe<C: TargetChannel + ?Sized>(
    channel: &C,
    helper: &str,
    req: &ProbeRequest<'_>,
    child: BoxId,
    timeout: Duration,
    unreadable: &(dyn Fn(&str) -> String + Sync),
) -> Result<ChildProbeReport, String> {
    let input = ChildProbeInput {
        protocol: CHILD_PROBE_PROTOCOL,
        box_id: child,
        spec_overlay: req.spec_overlay.clone(),
        agents: req.agents.clone(),
        existing: req.existing.clone(),
        now: req.now,
    };
    let scratch_error = |err: std::io::Error| {
        format!(
            "the probe's scratch directory {} on this box: {err}",
            req.scratch.display()
        )
    };
    std::fs::create_dir_all(&req.scratch).map_err(scratch_error)?;
    let stem = uuid::Uuid::new_v4();
    let files = ScratchFiles(vec![
        req.scratch.join(format!("child-probe-{stem}.in.json")),
        req.scratch.join(format!("child-probe-{stem}.out.json")),
    ]);
    let (input_path, output_path) = (&files.0[0], &files.0[1]);
    let json = serde_json::to_vec(&input).map_err(|err| format!("the probe's input: {err}"))?;
    write_private(input_path, &json).map_err(scratch_error)?;

    let spec = ExecSpec {
        verb: "htui child-probe",
        argv: vec![helper.to_owned(), "child-probe".to_owned()],
        stdin: StdinFrom::File {
            path: input_path.clone(),
            offset: 0,
        },
        stdout: StdoutTo::File {
            path: output_path.clone(),
            cap: PROBE_OUTPUT_CAP,
        },
        timeout,
    };
    let out = channel.exec(&spec).await.map_err(|err| err.to_string())?;
    if !out.ok() {
        return Err(unreadable(&format!(
            "htui child-probe ended with {}",
            last_line(&out)
        )));
    }
    let bytes = std::fs::read(output_path)
        .map_err(|err| unreadable(&format!("its output file cannot be read: {err}")))?;
    parse_report(&bytes, unreadable)
}

/// The child's stdout as its report.
fn parse_report(
    bytes: &[u8],
    unreadable: &(dyn Fn(&str) -> String + Sync),
) -> Result<ChildProbeReport, String> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Err(unreadable("it printed nothing"));
    }
    serde_json::from_slice(bytes).map_err(|err| unreadable(&escape_controls(&err.to_string())))
}

/// Writes one probe of `binding`'s target, docker or ssh (plan P13; MOD-131 plan P8): every
/// `Row` of a good probe with `upsert_agent_box` first, then [`WriteStore::record_target_probe`]
/// with the probe's image digest (`None` for ssh), so a target that reads ready already has its
/// agent rows. A failure writes `Failed` with its sentence and no row. Either way `by`, the box
/// that ran the probe, is the target's `probed_by` (MOD-131 M1, P9).
///
/// `login` makes the hints from the rows written: docker passes [`login_hints`] over its host,
/// ssh [`crate::ssh::probe::login_hints_for`].
///
/// # Errors
/// The store's, from the first write that fails.
pub async fn record_probe<S, F>(
    store: &S,
    by: BoxId,
    binding: &TargetBinding,
    outcome: &Result<ChildProbe, String>,
    at: DateTime<Utc>,
    login: F,
) -> Result<TargetProbeSummary, StoreError>
where
    S: WriteStore + ?Sized,
    F: FnOnce(&[AgentBox]) -> Vec<LoginHint>,
{
    let target = &binding.target;
    let probe = match outcome {
        Ok(probe) => probe,
        Err(error) => {
            let written = store
                .record_target_probe(&TargetProbe {
                    target: target.id,
                    at,
                    by,
                    outcome: TargetProbeOutcome::Failed {
                        error: error.clone(),
                    },
                })
                .await?;
            return Ok(TargetProbeSummary {
                target: written,
                agents_written: 0,
                login: Vec::new(),
            });
        }
    };

    let report = &probe.report;
    if let Some(error) = &report.spec_error {
        tracing::warn!(
            target = %target.name,
            error = %escape_controls(error),
            "the target's probe refused the stored spec overlay and used the seed"
        );
    }
    let mut rows = Vec::new();
    for agent in &report.agents {
        match agent {
            ChildAgentOutcome::Row(row) if Some(row.box_id) == target.box_id => {
                store.upsert_agent_box(row).await?;
                rows.push(row.clone());
            }
            ChildAgentOutcome::Row(row) => tracing::warn!(
                target = %target.name,
                agent = %row.agent_id,
                box_id = %row.box_id,
                "the target's probe reported a row of another box; it is not written"
            ),
            ChildAgentOutcome::Kept { agent, reason } => tracing::info!(
                target = %target.name,
                %agent,
                reason = %escape_controls(reason),
                "the target's probe left a row alone"
            ),
        }
    }
    let written = store
        .record_target_probe(&TargetProbe {
            target: target.id,
            at,
            by,
            outcome: TargetProbeOutcome::Probed {
                child: report.probe.clone(),
                os_family: report.os_family,
                arch: report.arch.clone(),
                image_digest: probe.image_digest.clone(),
            },
        })
        .await?;
    Ok(TargetProbeSummary {
        target: written,
        agents_written: rows.len(),
        login: login(&rows),
    })
}

/// [`login_hints_for`] with `host`'s own CLI and user.
#[must_use]
pub fn login_hints(
    host: &DockerHost,
    binding: &TargetBinding,
    rows: &[AgentBox],
    agents: &[Agent],
) -> Vec<LoginHint> {
    login_hints_for(host.cli().program(), host.user(), binding, rows, agents)
}

/// One [`LoginHint`] per row of `rows` whose probe says `unauthenticated` and whose agent is in
/// `agents`, each with [`login_command`] for `binding`'s target, run by `program` as `user`.
/// Empty when the locator names no image. A read passes `docker`, the command a person types
/// (MOD-44 M3, P40); [`login_hints`] passes the host's resolved CLI.
#[must_use]
pub fn login_hints_for(
    program: &Path,
    user: HostUser,
    binding: &TargetBinding,
    rows: &[AgentBox],
    agents: &[Agent],
) -> Vec<LoginHint> {
    let Ok(locator) = DockerLocator::of(&binding.target) else {
        return Vec::new();
    };
    let command = login_command(program, user, binding.target.id, &locator.image);
    hints_for(&command, rows, agents)
}

/// One [`LoginHint`] with `command` per row of `rows` whose probe says `unauthenticated` and
/// whose agent is in `agents`: both kinds' filter.
pub(crate) fn hints_for(command: &str, rows: &[AgentBox], agents: &[Agent]) -> Vec<LoginHint> {
    rows.iter()
        .filter(|row| unauthenticated(row))
        .filter_map(|row| agents.iter().find(|agent| agent.id == row.agent_id))
        .map(|agent| LoginHint {
            agent: agent.id,
            agent_name: agent.name.clone(),
            command: command.to_owned(),
        })
        .collect()
}

/// Whether `row`'s snapshot says nobody is logged in.
fn unauthenticated(row: &AgentBox) -> bool {
    row.probe
        .as_ref()
        .and_then(|probe| probe.get("status"))
        .and_then(serde_json::Value::as_str)
        == Some(ProbeStatus::Unauthenticated.as_str())
}

/// `docker <argv…>` under `timeout`, unclassified.
async fn call(
    cli: &DockerCli,
    verb: &'static str,
    argv: Vec<String>,
    timeout: Duration,
) -> Result<ExecOutput, String> {
    let spec = ExecSpec {
        verb,
        argv,
        stdin: StdinFrom::Null,
        stdout: StdoutTo::Tail,
        timeout,
    };
    cli.run_spec(&spec).await.map_err(|err| err.to_string())
}

/// The last non-empty stderr line, escaped; or how the command ended when it said nothing.
pub(crate) fn last_line(out: &ExecOutput) -> String {
    match out
        .stderr
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
    {
        Some(line) => escape_controls(line),
        None => match out.code {
            Some(code) => format!("exit {code}"),
            None => "ended by a signal".to_owned(),
        },
    }
}

/// A helper container's removal (plan P13 step 8; MOD-131 M4 P57): [`Removal::remove`] awaits
/// it, and a guard dropped without it, by a cancelled probe or a dropped install site, removes
/// the container from a spawned task.
#[derive(Debug)]
pub(crate) struct Removal {
    cli: DockerCli,
    name: String,
    armed: bool,
}

impl Removal {
    /// The removal of the container `name` through `cli`, armed.
    pub(crate) fn new(cli: DockerCli, name: String) -> Self {
        Self {
            cli,
            name,
            armed: true,
        }
    }

    /// The container's name.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// `rm -f` of the container, now; a failure is a warning.
    pub(crate) async fn remove(mut self) {
        self.armed = false;
        remove_logged(&self.cli, &self.name).await;
    }
}

impl Drop for Removal {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let (cli, name) = (self.cli.clone(), std::mem::take(&mut self.name));
        if tokio::runtime::Handle::try_current().is_ok() {
            drop(crate::contained::spawn(async move {
                remove_logged(&cli, &name).await;
            }));
        } else {
            tracing::warn!(
                container = %name,
                "a dropped helper container guard outside a runtime could not remove its \
                 container; remove it with docker rm -f"
            );
        }
    }
}

/// [`remove_container`], best effort: a failure is a warning.
async fn remove_logged(cli: &DockerCli, name: &str) {
    if let Err(error) = remove_container(cli, name).await {
        tracing::warn!(
            container = %name,
            %error,
            "the helper container was not removed; remove it with docker rm -f"
        );
    }
}

/// Writes `bytes` to the new file `path`, readable by this user only (mode `0600` on Unix): the
/// probe's input carries the launch environments' values (MOD-44 R1 A-L5). An existing file is
/// refused rather than reused.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(bytes)
}

/// Scratch files removed when dropped.
struct ScratchFiles(Vec<PathBuf>);

impl Drop for ScratchFiles {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_output_is_unreadable() {
        assert_eq!(
            parse_report(b" \n", &probe_output_unreadable).expect_err("empty"),
            probe_output_unreadable("it printed nothing")
        );
    }

    #[test]
    fn the_last_line_falls_back_to_the_exit() {
        let out = ExecOutput {
            code: Some(3),
            stderr: "first\nlast\x1b\n\n".to_owned(),
            ..ExecOutput::default()
        };
        assert_eq!(last_line(&out), "last\\u{1b}");
        let out = ExecOutput {
            code: Some(3),
            ..ExecOutput::default()
        };
        assert_eq!(last_line(&out), "exit 3");
    }
}
