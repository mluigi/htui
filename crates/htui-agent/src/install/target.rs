//! Installing an agent on a target (plan MOD-131 M4, P51, P54, P55, P59, P62): the wire of the
//! hidden verb `htui target-install`, the verb's whole body, and the driver that runs it through a
//! target channel.
//!
//! The route is P51's: the archive is downloaded and verified **on this box**, uploaded into the
//! target's `<root>/.staging/` as the file MOD-20's own download would have written, and then the
//! verb, run there, hashes it again and runs MOD-20's pipeline from the uploaded archive
//! ([`install_uploaded`]): verify, unpack, set aside, promote, the glob check, its own probe, keep or
//! roll back, retention, manifest. Every MOD-20 guarantee therefore holds on the remote, and the
//! verdict that is recorded is the box's own re-probe (P59), never the remote pipeline's probe.
//!
//! The verb ([`serve_here`]) reads one [`TargetInstallInput`] and answers one
//! [`TargetInstallReport`], as `child-probe` does: no store, keyring, log file or network. The
//! driver ([`facts_through`], [`install_through`]) writes the input to a scratch file on this box and
//! reads the report back from a capped one.
//!
//! Nothing here knows an agent's name (`R-AGT-5`): every coordinate is the plan's.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use htui_core::model::{Agent, AgentBox, BoxId, TargetId, TargetKind};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::run::{Uploaded, install_uploaded};
use super::{
    COMMAND_TIMEOUT, InstallConfig, InstallError, InstallJob, InstallOutcome, InstallPhase,
    InstallPlan, InstallProgress, InstallRecord, Installer, Layout, RootFacts, Throttle, fetch,
    layout,
};
use crate::docker::escape_controls;
use crate::docker::probe::last_line;
use crate::probe::{ProbeContext, ProbeEnv, ProbeStatus, Tier2, install_root};
use crate::target_channel::{ExecSpec, StdinFrom, StdoutTo, TargetChannel};

/// The version of the verb's stdin and stdout documents. The verb answers only its own.
pub const TARGET_INSTALL_PROTOCOL: u32 = 1;

/// How long the remote half of an install may run (plan P58): the verb's unpack, probe and
/// rollback, and the upload before it. Once the verb runs it is not cancelled; it finishes under
/// this bound, as MOD-20's post-promote steps do.
pub const REMOTE_INSTALL_TIMEOUT: Duration = COMMAND_TIMEOUT;

/// How long a `Facts` request may take: a directory listing, a manifest and a free-space read.
const FACTS_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// The most bytes `htui target-install` may print: one report line, far below this.
pub const TARGET_INSTALL_OUTPUT_CAP: u64 = 4 * 1024 * 1024;

/// Writes stdin to `$1` through a partial file beside it, its directory made first, then moves it
/// into place (plan P51 step 2, A4): M1's helper upload without the `chmod` and without its
/// stale-partial sweep, since `.staging/` has its own ([`Layout::sweep`]). The partial file goes
/// on any exit or `HUP`/`INT`/`TERM` before the move, so a killed client leaves nothing the next
/// sweep would not take.
pub const UPLOAD_ARCHIVE_SCRIPT: &str = r#"d=${1%/*}; mkdir -p "$d" || exit; t="$1.part.$$"; trap 'rm -f "$t"' EXIT; trap 'exit 1' HUP INT TERM; cat >"$t" && mv -f "$t" "$1" && trap - EXIT"#;

/// The verb's name in argv, after the helper's path.
const VERB: &str = "target-install";

// ---------------------------------------------------------------------------------------------
// The wire
// ---------------------------------------------------------------------------------------------

/// What the box that installs sends on the verb's stdin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetInstallInput {
    /// [`TARGET_INSTALL_PROTOCOL`] of the sender.
    pub protocol: u32,
    /// What is asked.
    pub request: TargetInstallRequest,
}

/// The two questions the verb answers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[expect(
    clippy::large_enum_variant,
    reason = "one request per process, serialised once and dropped; boxing the plan would only \
              add an allocation"
)]
pub enum TargetInstallRequest {
    /// The install root of the machine the verb runs on and what is on it, for the registry
    /// entry `id` ([`RootFacts`], plan P54).
    Facts {
        /// The registry entry id.
        id: String,
    },
    /// Run MOD-20's pipeline from the archive already uploaded under `nonce` (plan P56).
    Install {
        /// What `y` accepted, made on the planning machine.
        plan: InstallPlan,
        /// The registry row, for the glob check and the probe.
        agent: Agent,
        /// The target's bound box, which the probe's row names.
        box_id: BoxId,
        /// That box's stored row, so the probe honours a `manual` source.
        existing: Option<AgentBox>,
        /// The home the plan's root was computed under (plan A11): the root is compared
        /// relative to it.
        home: PathBuf,
        /// The upload's nonce ([`layout::nonce`]'s shape).
        nonce: String,
        /// Lowercase hex sha256 of what this box uploaded.
        sha256: String,
        /// What the record and the probe's row are stamped with.
        now: DateTime<Utc>,
    },
}

/// What the verb prints: one JSON line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetInstallReport {
    /// [`TARGET_INSTALL_PROTOCOL`].
    pub protocol: u32,
    /// The answer.
    pub answer: TargetInstallAnswer,
}

/// The verb's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetInstallAnswer {
    /// The answer to [`TargetInstallRequest::Facts`].
    Facts(RootFacts),
    /// The pipeline ran to its probe's verdict.
    Installed(RemoteInstallOutcome),
    /// The request could not be carried out; the sentence says why.
    Failed {
        /// The sentence, as this machine wrote it.
        message: String,
    },
}

/// [`InstallOutcome`] on the wire, without its rows (plan P55): the box that installs writes the
/// rows of its own re-probe (P59), never the remote pipeline's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteInstallOutcome {
    /// Promoted, probed `ready` or `unauthenticated` there, the siblings removed and the
    /// manifest written.
    Installed {
        /// What was recorded in the remote's manifest.
        record: InstallRecord,
        /// The version that was installed.
        version: String,
        /// `<root>/<id>/<version>/` on the remote.
        dir: PathBuf,
        /// The remote probe's status.
        status: ProbeStatus,
        /// The version directories retention removed, in name order.
        removed_versions: Vec<String>,
        /// This version was installed before and the archive hashes differently now.
        digest_changed: bool,
    },
    /// The remote probe said `missing` or `failed`.
    Failed {
        /// What was uploaded, whether or not it is still there.
        record: InstallRecord,
        /// The version that was being installed.
        version: String,
        /// The first probe's status: the verdict on the promoted tree.
        status: ProbeStatus,
        /// That probe's failure text, line by line.
        stderr_tail: Option<Vec<String>>,
        /// The version the remote was left resolving after a rollback; `None` when the tree was
        /// left in place.
        restored: Option<String>,
    },
}

impl RemoteInstallOutcome {
    /// The version the outcome is about.
    #[must_use]
    pub fn version(&self) -> &str {
        match self {
            Self::Installed { version, .. } | Self::Failed { version, .. } => version,
        }
    }

    /// The remote probe's status.
    #[must_use]
    pub fn status(&self) -> ProbeStatus {
        match self {
            Self::Installed { status, .. } | Self::Failed { status, .. } => *status,
        }
    }
}

impl From<&InstallOutcome> for RemoteInstallOutcome {
    fn from(outcome: &InstallOutcome) -> Self {
        match outcome {
            InstallOutcome::Installed {
                record,
                version,
                dir,
                status,
                removed_versions,
                digest_changed,
                ..
            } => Self::Installed {
                record: record.clone(),
                version: version.clone(),
                dir: dir.clone(),
                status: *status,
                removed_versions: removed_versions.clone(),
                digest_changed: *digest_changed,
            },
            InstallOutcome::Failed {
                record,
                version,
                status,
                stderr_tail,
                restored,
                ..
            } => Self::Failed {
                record: record.clone(),
                version: version.clone(),
                status: *status,
                stderr_tail: stderr_tail.clone(),
                restored: restored.clone(),
            },
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The plan and the done frame
// ---------------------------------------------------------------------------------------------

/// A pre-flight made from a target's [`RootFacts`] (plan P54): the consent evidence, sent back
/// unchanged by `TargetInstallConfirm`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetInstallPlan {
    /// The target installed on.
    pub target: TargetId,
    /// Its name, for the consent text and the notice.
    pub target_name: String,
    /// Where it is: the ssh destination, or `image <ref> on <dest>`.
    pub place: String,
    /// The home the facts' machine reported (plan A11): [`plan`](Self::plan)'s root is under it,
    /// and the install compares roots relative to it.
    pub home: PathBuf,
    /// MOD-20's plan, every path in it the target's.
    pub plan: InstallPlan,
}

impl TargetInstallPlan {
    /// `on      target <name> (<place>)`, then MOD-20's lines, whose `into` line is the remote
    /// directory.
    #[must_use]
    pub fn consent_lines(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "on      target {} ({})",
            escape_controls(&self.target_name),
            escape_controls(&self.place)
        )];
        lines.extend(self.plan.consent_lines());
        lines
    }
}

/// What a finished target install reports (plan P59): the remote pipeline's outcome and the
/// box's own re-probe of the target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetInstallDone {
    /// The target installed on.
    pub target: TargetId,
    /// Its name.
    pub target_name: String,
    /// The registry row's name.
    pub agent_name: String,
    /// What the verb reported.
    pub remote: RemoteInstallOutcome,
    /// The agent's row on the bound box after the re-probe: its status, `None` when the re-probe
    /// wrote no row for it, or the re-probe's own failure sentence.
    pub verdict: Result<Option<ProbeStatus>, String>,
}

impl TargetInstallDone {
    /// The one line a finished install leaves: `<agent> <version> installed on <target> ·
    /// <status>`, or MOD-20's failure shapes with `on <target>`; a re-probe that failed is said
    /// after a `·`.
    #[must_use]
    pub fn notice(&self) -> String {
        let target = escape_controls(&self.target_name);
        let reprobe_failed =
            |why: &str| format!(" \u{b7} the re-probe failed: {}", escape_controls(why));
        match &self.remote {
            RemoteInstallOutcome::Installed { version, .. } => {
                let head = format!(
                    "{} {} installed on {target}",
                    escape_controls(&self.agent_name),
                    escape_controls(version)
                );
                match &self.verdict {
                    Ok(Some(status)) => format!("{head} \u{b7} {}", status.as_str()),
                    Ok(None) => format!("{head} \u{b7} the re-probe wrote no row for it"),
                    Err(why) => format!("{head}{}", reprobe_failed(why)),
                }
            }
            RemoteInstallOutcome::Failed {
                version,
                status,
                stderr_tail,
                restored,
                ..
            } => {
                let line = stderr_tail
                    .as_deref()
                    .and_then(<[String]>::first)
                    .map_or_else(|| status.as_str().to_owned(), |line| escape_controls(line));
                let tail = match restored {
                    Some(previous) => format!("{} restored", escape_controls(previous)),
                    None => "the tree is left in place".to_owned(),
                };
                let head = format!(
                    "install of {} on {target} failed: {line}; {tail}",
                    escape_controls(version)
                );
                match &self.verdict {
                    Err(why) => format!("{head}{}", reprobe_failed(why)),
                    Ok(_) => head,
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Sentences (plan P62)
// ---------------------------------------------------------------------------------------------

/// Target `name` is of a kind the in-app install does not reach.
#[must_use]
pub fn target_install_kind_refused(name: &str, kind: TargetKind) -> String {
    let name = escape_controls(name);
    match kind {
        TargetKind::Docker => format!(
            "target {name} is a docker target: installing an agent into one comes with MOD-185"
        ),
        TargetKind::Local => format!(
            "target {name} runs on this box: install its agents in Settings \u{203a} Agents"
        ),
        other => format!(
            "target {name} is a {} target: agents install in-app on ssh and ssh_docker targets \
             only",
            other.as_str()
        ),
    }
}

/// `image`'s environment puts the install root at `root`, outside the home volume (plan P53):
/// a tree there would go with the container.
#[must_use]
pub fn target_install_root_not_kept(image: &str, root: &Path) -> String {
    format!(
        "image {} puts the agents' install root at {}, outside the home volume every container \
         of the target mounts: an install there would go with the container; unset \
         XDG_DATA_HOME and HTUI_AGENTS_ROOT in the image",
        escape_controls(image),
        escape_controls(&root.display().to_string())
    )
}

/// The archive uploaded to `place` does not hash to the one this box downloaded.
#[must_use]
pub fn upload_corrupt(place: &str) -> String {
    format!(
        "the archive uploaded to {} does not match the one this box downloaded (its sha256 \
         differs), so it was removed and nothing was unpacked; check the target's disk space and \
         install again",
        escape_controls(place)
    )
}

/// What `htui target-install` printed on `place` could not be read as its report; `why` says how.
#[must_use]
pub fn target_install_output_unreadable(place: &str, why: &str) -> String {
    format!(
        "htui target-install on {} answered no readable report: {}",
        escape_controls(place),
        escape_controls(why)
    )
}

/// The refusal of an input whose protocol is not this build's.
#[must_use]
pub fn target_install_protocol_unknown(got: u32) -> String {
    format!(
        "htui target-install speaks protocol {TARGET_INSTALL_PROTOCOL}, and the input is protocol \
         {got}"
    )
}

// ---------------------------------------------------------------------------------------------
// The verb's body
// ---------------------------------------------------------------------------------------------

/// The whole body of `htui target-install` on the machine `env` describes (plan P55).
///
/// `Facts` reads [`RootFacts`] of [`install_root`] (`config.disk_override` is the free space when
/// set). `Install` refuses a plan whose root, relative to the home it was planned under, is not
/// this machine's root relative to its own home (as they are when either root is outside its
/// home; [`InstallError::PlanChanged`], MOD-20 H-16, A11),
/// re-roots the plan at this machine's root, and runs [`install_uploaded`]; an upload that does
/// not hash to the sender's digest is [`upload_corrupt`], removed with nothing unpacked.
/// [`InstallConfig::root_override`] is never applied: it is the installing box's test seam.
///
/// Every failure to carry a request out is an answer ([`TargetInstallAnswer::Failed`]).
///
/// # Errors
/// [`target_install_protocol_unknown`] for an input of another protocol; nothing is read then.
pub async fn serve_here(
    input: &TargetInstallInput,
    env: &ProbeEnv,
    tier2: &dyn Tier2,
    config: InstallConfig,
) -> Result<TargetInstallReport, String> {
    if input.protocol != TARGET_INSTALL_PROTOCOL {
        return Err(target_install_protocol_unknown(input.protocol));
    }
    let answer = match &input.request {
        TargetInstallRequest::Facts { id } => {
            match RootFacts::read(env, id, config.disk_override).await {
                Ok(facts) => TargetInstallAnswer::Facts(facts),
                Err(error) => TargetInstallAnswer::Failed {
                    message: error.to_string(),
                },
            }
        }
        TargetInstallRequest::Install {
            plan,
            agent,
            box_id,
            existing,
            home,
            nonce,
            sha256,
            now,
        } => {
            let job = HereJob {
                plan,
                agent,
                box_id: *box_id,
                existing: existing.as_ref(),
                home,
                nonce,
                sha256,
                now: *now,
            };
            match install_here(job, env, tier2, config).await {
                Ok(outcome) => TargetInstallAnswer::Installed(RemoteInstallOutcome::from(&outcome)),
                Err(message) => TargetInstallAnswer::Failed { message },
            }
        }
    };
    Ok(TargetInstallReport {
        protocol: TARGET_INSTALL_PROTOCOL,
        answer,
    })
}

/// The fields of [`TargetInstallRequest::Install`], borrowed.
struct HereJob<'a> {
    plan: &'a InstallPlan,
    agent: &'a Agent,
    box_id: BoxId,
    existing: Option<&'a AgentBox>,
    home: &'a Path,
    nonce: &'a str,
    sha256: &'a str,
    now: DateTime<Utc>,
}

/// [`serve_here`]'s `Install`: the root check, the re-rooted plan, the pipeline.
async fn install_here(
    job: HereJob<'_>,
    env: &ProbeEnv,
    tier2: &dyn Tier2,
    config: InstallConfig,
) -> Result<InstallOutcome, String> {
    let plan = rooted_here(job.plan, job.home, env).map_err(|error| error.to_string())?;
    let archive =
        Layout::new(plan.root.clone()).staging_archive(&plan.registry_id, &plan.version, job.nonce);
    let installer = Installer::new(config).map_err(|error| error.to_string())?;
    let ctx = ProbeContext {
        env: env.clone(),
        now: job.now,
    };
    let outcome = install_uploaded(
        &installer,
        InstallJob {
            plan: &plan,
            agent: job.agent,
            box_id: job.box_id,
            existing: job.existing,
            ctx: &ctx,
            tier2,
        },
        Uploaded {
            nonce: job.nonce,
            sha256: job.sha256,
        },
        &mut |_| {},
        &CancellationToken::new(),
    )
    .await;
    match outcome {
        Ok(outcome) => Ok(outcome),
        // On the uploaded route the pipeline answers `Transport` for one thing only: the upload
        // does not hash to what the sender sent (`run.rs`, step 1), and the file is gone.
        Err(InstallError::Transport { .. }) => Err(upload_corrupt(&archive.display().to_string())),
        Err(error) => Err(error.to_string()),
    }
}

/// Whether the root `planned` (computed under `planned_home`) is the root `here` (under
/// `here_home`), plan A11. When both sit under their homes they are compared relative to them,
/// so a plan made in one container installs in another whose home differs (FakeDocker). A root
/// outside its home (`HTUI_AGENTS_ROOT=/opt/agents` over ssh) has no relative form, so the roots
/// are then compared as they are: MOD-20 H-16's absolute check. On ssh_docker such a root never
/// gets here: the facts step refuses it (P53, [`target_install_root_not_kept`]).
fn same_root(planned: &Path, planned_home: &Path, here: &Path, here_home: &Path) -> bool {
    match (
        planned.strip_prefix(planned_home),
        here.strip_prefix(here_home),
    ) {
        (Ok(planned), Ok(here)) => planned == here,
        _ => planned == here,
    }
}

/// `plan` re-rooted at this machine's install root, after checking that the root it names,
/// relative to `home`, is this machine's root relative to its own home ([`same_root`], plan A11).
/// Under real docker and over ssh both homes are equal, so this is MOD-20 H-16's absolute check.
fn rooted_here(
    plan: &InstallPlan,
    home: &Path,
    env: &ProbeEnv,
) -> Result<InstallPlan, InstallError> {
    let changed = |what: String| InstallError::PlanChanged { what };
    let here = install_root(env).ok_or_else(|| {
        changed(
            "this machine has no install root (HTUI_AGENTS_ROOT and its data directory are unset)"
                .to_owned(),
        )
    })?;
    let here_home = env
        .home
        .as_deref()
        .ok_or_else(|| changed("this machine has no home directory".to_owned()))?;
    if !same_root(&plan.root, home, &here, here_home) {
        return Err(changed(format!(
            "it installs under {} and this machine's install root is {}",
            plan.root.display(),
            here.display()
        )));
    }
    let mut rooted = plan.clone();
    rooted.install_dir = Layout::new(here.clone()).version_dir(&plan.registry_id, &plan.version);
    rooted.root = here;
    Ok(rooted)
}

// ---------------------------------------------------------------------------------------------
// The driver
// ---------------------------------------------------------------------------------------------

/// Where the verb runs: the channel to the target, the helper's path there, and the target in
/// words for sentences.
#[derive(Debug, Clone, Copy)]
pub struct SiteRef<'a> {
    /// The channel every exec goes through.
    pub channel: &'a dyn TargetChannel,
    /// The helper's path on the target.
    pub helper: &'a str,
    /// The ssh destination, or `image <ref> on <dest>`.
    pub place: &'a str,
}

/// The row-side inputs of [`install_through`].
#[derive(Debug, Clone, Copy)]
pub struct TargetInstallJob<'a> {
    /// What `y` accepted.
    pub plan: &'a TargetInstallPlan,
    /// The registry row being installed for.
    pub agent: &'a Agent,
    /// The target's bound box.
    pub box_id: BoxId,
    /// That box's stored row.
    pub existing: Option<&'a AgentBox>,
}

/// The facts of the target's install root for the registry entry `id`: one `Facts` request
/// through `channel`, its input and report in scratch files under `scratch` (removed after).
///
/// # Errors
/// The channel's sentence; [`target_install_output_unreadable`] when the report cannot be read or
/// answers something else; the verb's own sentence, escaped, when it failed.
pub async fn facts_through(
    channel: &dyn TargetChannel,
    helper: &str,
    id: &str,
    place: &str,
    scratch: &Path,
) -> Result<RootFacts, String> {
    let input = TargetInstallInput {
        protocol: TARGET_INSTALL_PROTOCOL,
        request: TargetInstallRequest::Facts { id: id.to_owned() },
    };
    let report = run_verb(channel, helper, place, scratch, &input, FACTS_TIMEOUT).await?;
    match report.answer {
        TargetInstallAnswer::Facts(facts) => Ok(facts),
        TargetInstallAnswer::Failed { message } => Err(escape_controls(&message)),
        TargetInstallAnswer::Installed(_) => Err(target_install_output_unreadable(
            place,
            "it answered an install to a facts request",
        )),
    }
}

/// A consented target install, P51's steps (plan MOD-131 M4):
///
/// 1. **Here**: [`fetch::download`] into `scratch` (`Downloading` frames), then `Verifying`:
///    [`fetch::verify_digest`] against the published digest. A mismatch sends nothing.
/// 2. `Facts` through the site, then `Uploading`: [`UPLOAD_ARCHIVE_SCRIPT`] writes the download to
///    `<root>/.staging/<id>-<version>-<nonce>.archive` under the root the site **itself** answered
///    (A11), never a path taken from the plan.
/// 3. **There**: `<helper> target-install` with [`TargetInstallRequest::Install`] on stdin, under
///    [`REMOTE_INSTALL_TIMEOUT`], and its report read back.
///
/// `cancel` is observed through the download, the facts and the upload (the exec is dropped; the
/// upload script's trap or the next sweep takes its partial file); once the verb runs it finishes.
/// The scratch files are removed on every path.
///
/// # Errors
/// [`InstallError::Cancelled`]; the download's errors and [`InstallError::DigestMismatch`];
/// [`InstallError::PlanChanged`] when the site's root is not the plan's ([`same_root`]);
/// [`InstallError::Transport`] with the channel's, the upload's or the verb's sentence (a remote
/// `Failed` answer is its sentence, escaped), or [`target_install_output_unreadable`].
pub async fn install_through(
    site: SiteRef<'_>,
    installer: &Installer,
    job: TargetInstallJob<'_>,
    scratch: &Path,
    progress: &mut (dyn FnMut(InstallProgress) + Send),
    cancel: &CancellationToken,
) -> Result<RemoteInstallOutcome, InstallError> {
    let target_plan = job.plan;
    let plan = &target_plan.plan;
    let transport = |message: String| InstallError::Transport { message };
    std::fs::create_dir_all(scratch).map_err(|error| scratch_error(scratch, &error))?;
    let nonce = layout::nonce();
    let local = ScratchFiles(vec![
        scratch.join(format!("target-install-{}.archive", uuid::Uuid::new_v4())),
    ]);

    // 1. Here.
    let mut throttle = Throttle::new(installer.config().progress_every);
    let downloaded = fetch::download(
        installer,
        plan,
        &local.0[0],
        &mut throttle,
        progress,
        cancel,
    )
    .await?;
    stop_if_cancelled(cancel)?;
    progress(InstallProgress {
        phase: InstallPhase::Verifying,
        done: 0,
        total: None,
    });
    fetch::verify_digest(plan.sha256.as_deref(), &downloaded.sha256)?;
    stop_if_cancelled(cancel)?;

    // 2. The site's own root, then the upload into it.
    let facts = cancellable(
        cancel,
        facts_through(
            site.channel,
            site.helper,
            &plan.registry_id,
            site.place,
            scratch,
        ),
    )
    .await?
    .map_err(transport)?;
    if !same_root(&plan.root, &target_plan.home, &facts.root, &facts.home) {
        return Err(InstallError::PlanChanged {
            what: format!(
                "{} now installs under {}, and the plan under {}",
                escape_controls(site.place),
                facts.root.display(),
                plan.root.display()
            ),
        });
    }
    let remote_archive =
        Layout::new(facts.root.clone()).staging_archive(&plan.registry_id, &plan.version, &nonce);
    progress(InstallProgress {
        phase: InstallPhase::Uploading,
        done: 0,
        total: Some(downloaded.bytes),
    });
    let upload = ExecSpec {
        verb: "upload archive",
        argv: vec![
            "sh".to_owned(),
            "-c".to_owned(),
            UPLOAD_ARCHIVE_SCRIPT.to_owned(),
            "htui-up".to_owned(),
            remote_archive.to_string_lossy().into_owned(),
        ],
        stdin: StdinFrom::File {
            path: downloaded.path.clone(),
            offset: 0,
        },
        stdout: StdoutTo::Tail,
        timeout: REMOTE_INSTALL_TIMEOUT,
    };
    let out = cancellable(cancel, site.channel.exec(&upload))
        .await?
        .map_err(|error| transport(error.to_string()))?;
    if !out.ok() {
        return Err(transport(format!(
            "the upload of the archive to {} failed: {}",
            escape_controls(site.place),
            last_line(&out)
        )));
    }
    stop_if_cancelled(cancel)?;
    drop(local);

    // 3. There. Not cancelled from here: the verb promotes, and a promoted tree is committed.
    let input = TargetInstallInput {
        protocol: TARGET_INSTALL_PROTOCOL,
        request: TargetInstallRequest::Install {
            plan: plan.clone(),
            agent: job.agent.clone(),
            box_id: job.box_id,
            existing: job.existing.cloned(),
            home: target_plan.home.clone(),
            nonce,
            sha256: downloaded.sha256,
            now: Utc::now(),
        },
    };
    let report = run_verb(
        site.channel,
        site.helper,
        site.place,
        scratch,
        &input,
        REMOTE_INSTALL_TIMEOUT,
    )
    .await
    .map_err(transport)?;
    match report.answer {
        TargetInstallAnswer::Installed(outcome) => Ok(outcome),
        TargetInstallAnswer::Failed { message } => Err(transport(escape_controls(&message))),
        TargetInstallAnswer::Facts(_) => Err(transport(target_install_output_unreadable(
            site.place,
            "it answered facts to an install request",
        ))),
    }
}

/// `fut`, unless `cancel` trips first; the future is dropped then.
async fn cancellable<T>(
    cancel: &CancellationToken,
    fut: impl Future<Output = T>,
) -> Result<T, InstallError> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(InstallError::Cancelled),
        value = fut => Ok(value),
    }
}

/// [`InstallError::Cancelled`] once the token is tripped.
fn stop_if_cancelled(cancel: &CancellationToken) -> Result<(), InstallError> {
    if cancel.is_cancelled() {
        Err(InstallError::Cancelled)
    } else {
        Ok(())
    }
}

/// `<helper> target-install` through `channel`: `input` from a scratch file, the report to
/// another (at most [`TARGET_INSTALL_OUTPUT_CAP`] bytes), both removed after.
///
/// A report that parses is taken whatever the exit code (the verb exits non-zero on a `Failed`
/// answer); one that does not is [`target_install_output_unreadable`], naming the exit when the
/// verb did not exit 0.
async fn run_verb(
    channel: &dyn TargetChannel,
    helper: &str,
    place: &str,
    scratch: &Path,
    input: &TargetInstallInput,
    timeout: Duration,
) -> Result<TargetInstallReport, String> {
    let unreadable = |why: &str| target_install_output_unreadable(place, why);
    std::fs::create_dir_all(scratch).map_err(|error| scratch_error(scratch, &error).to_string())?;
    let stem = uuid::Uuid::new_v4();
    let files = ScratchFiles(vec![
        scratch.join(format!("target-install-{stem}.in.json")),
        scratch.join(format!("target-install-{stem}.out.json")),
    ]);
    let (input_path, output_path) = (&files.0[0], &files.0[1]);
    let json =
        serde_json::to_vec(input).map_err(|error| format!("the install's input: {error}"))?;
    write_private(input_path, &json).map_err(|error| scratch_error(scratch, &error).to_string())?;

    let spec = ExecSpec {
        verb: "htui target-install",
        argv: vec![helper.to_owned(), VERB.to_owned()],
        stdin: StdinFrom::File {
            path: input_path.clone(),
            offset: 0,
        },
        stdout: StdoutTo::File {
            path: output_path.clone(),
            cap: TARGET_INSTALL_OUTPUT_CAP,
        },
        timeout,
    };
    let out = channel
        .exec(&spec)
        .await
        .map_err(|error| error.to_string())?;
    let bytes = std::fs::read(output_path).unwrap_or_default();
    let parsed = if bytes.iter().all(u8::is_ascii_whitespace) {
        Err("it printed nothing".to_owned())
    } else {
        serde_json::from_slice::<TargetInstallReport>(&bytes).map_err(|error| error.to_string())
    };
    let report = match parsed {
        Ok(report) => report,
        Err(_) if !out.ok() => {
            return Err(unreadable(&format!(
                "htui target-install ended with {}",
                last_line(&out)
            )));
        }
        Err(why) => return Err(unreadable(&why)),
    };
    if report.protocol != TARGET_INSTALL_PROTOCOL {
        return Err(unreadable(&format!(
            "it speaks protocol {}, and this build protocol {TARGET_INSTALL_PROTOCOL}",
            report.protocol
        )));
    }
    Ok(report)
}

/// A scratch directory on this box that cannot be used.
fn scratch_error(scratch: &Path, error: &std::io::Error) -> InstallError {
    InstallError::Io {
        what: format!(
            "the install's scratch directory {} on this box",
            scratch.display()
        ),
        message: error.to_string(),
    }
}

/// Writes `bytes` to the new file `path`, readable by this user only (mode `0600` on Unix). An
/// existing file is refused rather than reused.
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
