//! The targets behind `Settings > Targets` (MOD-44 M3, P37, P38, P40, P41, P42): every
//! non-retired target with its bound box, the machine that box runs on, its status and why, the
//! agents its last probe found and how a person logs them in.
//!
//! One read per event, one reply out; the section renders only the last snapshot and never
//! patches a row into it (the rule [`crate::prompt_settings`] states in its module doc). The
//! writes are the add (P38: `create_target` then `attach_child_box`, the create undone when the
//! attach is refused) and the retire (P41: `retire_target`, a compare-and-set on
//! `target.updated_at`). The probe is the agent runtime's, not this module's (P39).
//!
//! The login commands are derived on every read from the bound box's `unauthenticated` rows and
//! never stored (MOD-44 D4, P40). A read never locates docker or ssh: the command names `docker`
//! or `ssh`, the program a person types.
//!
//! MOD-131 M1 (P12) adds the `ssh` kind: its add is `create_target` alone (the remote box is
//! bound at the first probe), and any box manages it (D1), so it is never [`TargetRow::elsewhere`].
//! MOD-131 M3 (P46) adds `ssh_docker` the same way: its add is `create_target` alone, and its
//! first probe binds the remote machine and a container box under it.

use std::future::Future;
use std::path::Path;

use chrono::{DateTime, Utc};
use htui_agent::docker::container::{DockerLocator, HostUser};
use htui_agent::docker::not_linux;
use htui_agent::docker::probe::{LoginHint, login_hints_for};
use htui_agent::probe::ProbeStatus;
use htui_agent::ssh::docker::SshDockerLocator;
use htui_agent::ssh::{SshLocator, ssh_not_linux};
use htui_core::model::{
    Agent, AgentBox, AgentId, AttachedBox, BoxId, BoxRow, NewChildBox, NewTarget, Target,
    TargetBinding, TargetId, TargetKind, TargetStatus, target_name_refusal,
};
use htui_core::store::{CasOutcome, ReadStore, Result, StoreError, WriteStore};
use htui_store::{Backend, DATABASE_UNREACHABLE, Writer};

use crate::store_worker::{StoreReply, StoreRequest};

/// The most bytes an image reference may take once trimmed (P38 step 1).
pub const IMAGE_MAX: usize = 512;

/// The why of a target row read offline: the boxes are not mirrored, so the status is the
/// server's to tell.
pub const OFFLINE_WHY: &str = "offline \u{b7} its status needs the server";

/// The why of a docker target whose host lacks the `docker` tag (P42).
pub const NO_DOCKER_TAG: &str =
    "this box has no docker tag \u{b7} probe it in Settings \u{203a} Boxes";

/// The why of an `ssh_docker` target whose remote machine was probed without the `docker` tag,
/// and whose last probe recorded no error (MOD-131 M3 P46); [`why`] adds ` · <p> probes it`.
pub const REMOTE_NO_DOCKER_TAG: &str = "the remote machine has no docker tag";

/// One read (P37): this box, its row, and every non-retired target.
///
/// `PartialEq` only: [`BoxRow`] derives no `Eq`.
#[derive(Debug, Clone, PartialEq)]
pub struct TargetsSnapshot {
    /// This process's box, from `Backend::box_info`; `None` before registration.
    pub here: Option<BoxId>,
    /// This box's row; `None` before registration and offline (`box` rows are read through the
    /// writer).
    pub host: Option<BoxRow>,
    /// Every non-retired target, in `ReadStore::targets` order (name, then id).
    pub rows: Vec<TargetRow>,
    /// The target the add that answered this snapshot created, for the section to select.
    pub added: Option<TargetId>,
    /// Read from the mirror: no writer, so the rows carry no boxes and every write is refused.
    pub offline: bool,
    /// Why the read after an applied write failed (MOD-44 R1 S-L1): the write is answered as
    /// applied with no rows, and the section keeps its list and reads again.
    pub read_failed: Option<String>,
}

/// One listed target (P37).
#[derive(Debug, Clone, PartialEq)]
pub struct TargetRow {
    /// The `target` row.
    pub target: Target,
    /// The box `target.box_id` names: a docker target's container box.
    pub bound: Option<BoxRow>,
    /// The machine `bound` runs on: its parent for a container, else `bound` itself.
    pub host: Option<BoxRow>,
    /// [`Target::status`] over `bound` and `host`.
    pub status: TargetStatus,
    /// [`why`] at the time of the read, with no probe key: the section renders its own with the
    /// key its stack binds.
    pub why: String,
    /// Every **enabled** agent row, by name (MOD-131 M4 P60), with the bound box's status where
    /// its probe recorded one; empty for the local target and offline.
    pub agents: Vec<TargetAgent>,
    /// How a person logs in each `unauthenticated` agent (P40); a docker target's is empty off
    /// Linux.
    pub login: Vec<LoginHint>,
    /// The hostname of the box that ran the last probe (MOD-131 P12): `None` before a probe, and
    /// when that box is not listed or the probe predates `probed_by` (and offline).
    pub probed_from: Option<String>,
}

/// One agent of a target's card (MOD-131 M4 P60).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetAgent {
    /// The agent row.
    pub id: AgentId,
    /// Its name.
    pub name: String,
    /// The status the bound box's `agent_box` row records; `None` when no probe wrote one.
    pub status: Option<ProbeStatus>,
    /// Whether the row declares an in-app source (`launch::declares_install`).
    pub installable: bool,
}

impl TargetRow {
    /// The `(name, status)` of each agent whose probe recorded a status, by name: what the
    /// detail lists.
    pub fn probed_agents(&self) -> impl Iterator<Item = (&str, ProbeStatus)> {
        self.agents
            .iter()
            .filter_map(|agent| agent.status.map(|status| (agent.name.as_str(), status)))
    }

    /// The hostname of the machine this target runs on when that is not `here` (P37): such a
    /// target is managed on its own machine. `None` for an unbound or local target, for an `ssh`
    /// or `ssh_docker` one, which any box drives (MOD-131 D1), and when `here` is unknown.
    #[must_use]
    pub fn elsewhere(&self, here: Option<BoxId>) -> Option<&str> {
        let here = here?;
        if matches!(
            self.target.kind,
            TargetKind::Local | TargetKind::Ssh | TargetKind::SshDocker
        ) {
            return None;
        }
        self.host
            .as_ref()
            .filter(|host| host.id != here)
            .map(|host| host.hostname.as_str())
    }

    /// The sentence that says this row is managed on another machine ([`Self::elsewhere`]):
    /// [`enrolled_elsewhere`] for an enrolled target, else [`target_elsewhere`].
    #[must_use]
    pub fn elsewhere_sentence(&self, here: Option<BoxId>) -> Option<String> {
        let host = self.elsewhere(here)?;
        Some(if self.target.kind == TargetKind::Enrolled {
            enrolled_elsewhere(&self.target.name, host)
        } else {
            target_elsewhere(&self.target.name, host)
        })
    }

    /// Whether the section only shows this row (P37): the local target, and a target another
    /// machine manages.
    #[must_use]
    pub fn read_only(&self, here: Option<BoxId>) -> bool {
        self.target.kind == TargetKind::Local || self.elsewhere(here).is_some()
    }
}

/// The five request names, in [`StoreRequest`] order.
///
/// [`StoreRequest::name`]'s arms and the section's `Failed` match both read from here.
pub const REQUEST_NAMES: [&str; 5] = [
    "targets",
    "add_docker_target",
    "retire_target",
    "add_ssh_target",
    "add_ssh_docker_target",
];

/// The **read**'s name: a refused read leaves the section with no list.
pub const READ_NAME: &str = REQUEST_NAMES[0];

/// P38 step 1: an image reference that is empty, longer than [`IMAGE_MAX`] bytes, starts with
/// `-` (docker would read it as an option: MOD-44 R1 S-L4), or holds a space or a control
/// character.
#[must_use]
pub fn image_refused(name: &str) -> String {
    format!(
        "target {name}: the image must be 1 to {IMAGE_MAX} bytes, not start with -, and hold no \
         space or control character"
    )
}

/// P37: a target whose machine is another box is managed there.
#[must_use]
pub fn target_elsewhere(name: &str, host: &str) -> String {
    format!("target {name} belongs to box {host}; manage it there")
}

/// MOD-47 M3 D5: an enrolled target is managed by its own worker, on `host`.
#[must_use]
pub fn enrolled_elsewhere(name: &str, host: &str) -> String {
    format!("target {name} is managed by its worker on {host}")
}

/// The status's why (P42), first match first, over [`Target::status`]:
///
/// - `Planned`: `planned · runs once <owner> lands`;
/// - `Unprepared` with no bound box: `no box yet · <p> probes it` for an `ssh` or `ssh_docker`
///   target, whose probe binds the remote machine (MOD-131 M2 P30, M3 P46), else
///   `no container box yet · <p> probes it`;
/// - `Unprepared`, never probed: `never probed · <p> probes it`;
/// - `Unreachable` with a probe error: the error's first non-blank line;
/// - `Unreachable` otherwise: [`REMOTE_NO_DOCKER_TAG`]` · <p> probes it` for an `ssh_docker`
///   target, whose remote machine lacks the `docker` tag, else [`NO_DOCKER_TAG`];
/// - `Unprepared`, an `enrolled` target: `waiting for its worker's first probe` (no probe key: only
///   its worker probes it, MOD-47 M3 D5);
/// - `Ready`: `ready · probed <age>`, or `ready` when never probed (the local target); an
///   `enrolled` target adds ` · worker seen <age>`, the bound box's last beat.
///
/// `<p>` is `probe_key`, the chord that probes; ` · <p> probes it` is dropped when it is `None`.
/// Pure: the age is `now - probed_at`.
#[must_use]
pub fn why(
    target: &Target,
    bound: Option<&BoxRow>,
    host: Option<&BoxRow>,
    probe_key: Option<&str>,
    now: DateTime<Utc>,
) -> String {
    let probes = |what: &str| match probe_key {
        Some(key) => format!("{what} \u{b7} {key} probes it"),
        None => what.to_owned(),
    };
    match target.status(bound, host) {
        TargetStatus::Planned => match target.kind.owner() {
            Some(owner) => format!("planned \u{b7} runs once {owner} lands"),
            None => "planned".to_owned(),
        },
        // MOD-47 M3 D5: the TUI cannot probe an enrolled target, so no key is named.
        TargetStatus::Unprepared if target.kind == TargetKind::Enrolled => {
            "waiting for its worker's first probe".to_owned()
        }
        TargetStatus::Unprepared if bound.is_none() => match target.kind {
            TargetKind::Ssh | TargetKind::SshDocker => probes("no box yet"),
            _ => probes("no container box yet"),
        },
        TargetStatus::Unprepared => probes("never probed"),
        TargetStatus::Unreachable => match &target.probe_error {
            Some(error) => error
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or_default()
                .to_owned(),
            None if target.kind == TargetKind::SshDocker => probes(REMOTE_NO_DOCKER_TAG),
            None => NO_DOCKER_TAG.to_owned(),
        },
        TargetStatus::Ready => match target.probed_at {
            Some(at) if target.kind == TargetKind::Enrolled => {
                let probed = format!("ready \u{b7} probed {}", age(now, at));
                match bound {
                    Some(worker) => {
                        format!(
                            "{probed} \u{b7} worker seen {}",
                            age(now, worker.last_seen_at)
                        )
                    }
                    None => probed,
                }
            }
            Some(at) => format!("ready \u{b7} probed {}", age(now, at)),
            None => "ready".to_owned(),
        },
    }
}

/// `now - since` as `42s`, `5m`, `3h` or `2d`, floored at 0.
fn age(now: DateTime<Utc>, since: DateTime<Utc>) -> String {
    match u64::try_from((now - since).num_seconds()).unwrap_or(0) {
        s if s < 60 => format!("{s}s"),
        s if s < 3_600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3_600),
        s => format!("{}d", s / 86_400),
    }
}

/// `box_id`'s row among `boxes`.
fn find(boxes: &[BoxRow], box_id: BoxId) -> Option<&BoxRow> {
    boxes.iter().find(|row| row.id == box_id)
}

/// `target`'s bound box and the machine it runs on (`TargetBinding`'s rule).
fn place(target: &Target, boxes: &[BoxRow]) -> (Option<BoxRow>, Option<BoxRow>) {
    let bound = target.box_id.and_then(|id| find(boxes, id));
    let host = bound.and_then(|row| match row.parent_box_id {
        Some(parent) => find(boxes, parent),
        None => Some(row),
    });
    (bound.cloned(), host.cloned())
}

/// Every enabled one of `agents`, by name (MOD-131 M4 P60): its status from its row among
/// `rows` (the bound box's) when the probe recorded one, and whether it declares an in-app
/// source.
fn agent_statuses(rows: &[AgentBox], agents: &[Agent]) -> Vec<TargetAgent> {
    let status_of = |agent: &Agent| {
        let row = rows.iter().find(|row| row.agent_id == agent.id)?;
        let status = row.probe.as_ref()?.get("status")?.clone();
        serde_json::from_value::<ProbeStatus>(status).ok()
    };
    let mut out: Vec<_> = agents
        .iter()
        .filter(|agent| agent.enabled)
        .map(|agent| TargetAgent {
            id: agent.id,
            name: agent.name.clone(),
            status: status_of(agent),
            installable: htui_agent::launch::declares_install(&agent.launch),
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// One read (P37): `box_info` for this box and `targets()` from the backend, then, online,
/// `boxes()`, `agents()` and `agent_boxes` of each bound docker or ssh_docker target's container
/// box and each bound ssh target's remote box (MOD-131 P12, M3 P46) through the writer. Offline (no writer) the targets come from the mirror with no boxes, and every
/// non-local row's why is [`OFFLINE_WHY`].
///
/// # Errors
/// Whatever the store reports.
pub async fn snapshot(backend: &Backend, added: Option<TargetId>) -> Result<TargetsSnapshot> {
    let here = backend.box_info().await?.map(|info| info.box_id);
    let live: Vec<Target> = ReadStore::targets(backend)
        .await?
        .into_iter()
        .filter(|target| target.retired_at.is_none())
        .collect();
    let now = Utc::now();
    let Some(writer) = backend.writer() else {
        let rows = live
            .into_iter()
            .map(|target| {
                let status = target.status(None, None);
                let why = if target.kind == TargetKind::Local {
                    why(&target, None, None, None, now)
                } else {
                    OFFLINE_WHY.to_owned()
                };
                TargetRow {
                    target,
                    bound: None,
                    host: None,
                    status,
                    why,
                    agents: Vec::new(),
                    login: Vec::new(),
                    probed_from: None,
                }
            })
            .collect();
        return Ok(TargetsSnapshot {
            here,
            host: None,
            rows,
            added,
            offline: true,
            read_failed: None,
        });
    };

    let boxes: Vec<BoxRow> = WriteStore::boxes(&writer)
        .await?
        .into_iter()
        .map(|record| record.row)
        .collect();
    let host = here.and_then(|id| find(&boxes, id)).cloned();
    let agents: Vec<Agent> = backend
        .agents()
        .await?
        .into_iter()
        .map(|summary| summary.agent)
        .collect();
    // Off Linux there is no user to run a login shell as, so there are no hints (P40).
    let user = HostUser::current().ok();
    let mut rows = Vec::with_capacity(live.len());
    for target in live {
        let (bound, host_of) = place(&target, &boxes);
        let child_rows = match &bound {
            Some(child)
                if matches!(
                    target.kind,
                    TargetKind::Docker
                        | TargetKind::Ssh
                        | TargetKind::SshDocker
                        | TargetKind::Enrolled
                ) =>
            {
                backend.agent_boxes(child.id).await?
            }
            _ => Vec::new(),
        };
        let status = target.status(bound.as_ref(), host_of.as_ref());
        let why = why(&target, bound.as_ref(), host_of.as_ref(), None, now);
        // The local target is installed on in Settings › Agents: its card lists none.
        let agents_of = if target.kind == TargetKind::Local {
            Vec::new()
        } else {
            agent_statuses(&child_rows, &agents)
        };
        let probed_from = target
            .probed_at
            .and(target.probed_by)
            .and_then(|by| find(&boxes, by))
            .map(|row| row.hostname.clone());
        let binding = TargetBinding {
            target,
            bound,
            host: host_of,
        };
        let login = match binding.target.kind {
            TargetKind::Ssh => SshLocator::of(&binding.target).map_or_else(
                |_| Vec::new(),
                |locator| {
                    htui_agent::ssh::probe::login_hints_for(
                        Path::new("ssh"),
                        &locator,
                        &child_rows,
                        &agents,
                    )
                },
            ),
            // MOD-131 M3 P43: the ssh login, then a throwaway container of the image there.
            TargetKind::SshDocker => SshDockerLocator::of(&binding.target).map_or_else(
                |_| Vec::new(),
                |locator| {
                    htui_agent::ssh::docker_probe::login_hints_for(
                        Path::new("ssh"),
                        &locator,
                        binding.target.id,
                        &child_rows,
                        &agents,
                    )
                },
            ),
            _ => user.map_or_else(Vec::new, |user| {
                login_hints_for(Path::new("docker"), user, &binding, &child_rows, &agents)
            }),
        };
        let TargetBinding {
            target,
            bound,
            host: host_of,
        } = binding;
        rows.push(TargetRow {
            target,
            bound,
            host: host_of,
            status,
            why,
            agents: agents_of,
            login,
            probed_from,
        });
    }
    Ok(TargetsSnapshot {
        here,
        host,
        rows,
        added,
        offline: false,
        read_failed: None,
    })
}

/// What a write that applied answers (MOD-44 R1 S-L1): `read`, the read after it, or when that
/// read failed, a snapshot with no rows, `added`, and the read's error in `read_failed`, so a
/// write is never reported refused because the list could not be read after it.
#[must_use]
pub fn after_write(read: Result<TargetsSnapshot>, added: Option<TargetId>) -> TargetsSnapshot {
    read.unwrap_or_else(|err| TargetsSnapshot {
        here: None,
        host: None,
        rows: Vec::new(),
        added,
        offline: false,
        read_failed: Some(err.to_string()),
    })
}

/// The three store calls an add makes (P38), apart from the rest of [`WriteStore`] so a test can
/// refuse one of them.
pub trait TargetWrites: Send + Sync {
    /// [`WriteStore::create_target`].
    fn create_target(&self, new: NewTarget) -> impl Future<Output = Result<Target>> + Send;
    /// [`WriteStore::attach_child_box`].
    fn attach_child_box(
        &self,
        new: NewChildBox,
    ) -> impl Future<Output = Result<AttachedBox>> + Send;
    /// [`WriteStore::delete_target`].
    fn delete_target(&self, id: TargetId) -> impl Future<Output = Result<()>> + Send;
}

impl TargetWrites for Writer {
    fn create_target(&self, new: NewTarget) -> impl Future<Output = Result<Target>> + Send {
        WriteStore::create_target(self, new)
    }

    fn attach_child_box(
        &self,
        new: NewChildBox,
    ) -> impl Future<Output = Result<AttachedBox>> + Send {
        WriteStore::attach_child_box(self, new)
    }

    fn delete_target(&self, id: TargetId) -> impl Future<Output = Result<()>> + Send {
        WriteStore::delete_target(self, id)
    }
}

/// The trimmed image of an add of `name` on `image`, or why it is refused (P38 step 1): this
/// build runs no docker target ([`not_linux`]), then [`image_refused`], then
/// [`target_name_refusal`].
///
/// # Errors
/// The refusals above, as [`StoreError::Constraint`].
pub fn check_add<'a>(name: &str, image: &'a str) -> Result<&'a str> {
    if !TargetKind::Docker.runnable() {
        return Err(StoreError::Constraint(not_linux()));
    }
    let image = trimmed_image(name, image)?;
    if let Some(refusal) = target_name_refusal(name) {
        return Err(StoreError::Constraint(refusal));
    }
    Ok(image)
}

/// `image` trimmed, or [`image_refused`] (P38 step 1).
fn trimmed_image<'a>(name: &str, image: &'a str) -> Result<&'a str> {
    let image = image.trim();
    if image.is_empty()
        || image.len() > IMAGE_MAX
        || image.starts_with('-')
        || image.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(StoreError::Constraint(image_refused(name)));
    }
    Ok(image)
}

/// The container box's hostname (P38 step 3): the target's name, or `<name> (container)` when
/// that is the parent's own hostname.
#[must_use]
pub fn child_hostname(name: &str, parent: &str) -> String {
    if name == parent {
        format!("{name} (container)")
    } else {
        name.to_owned()
    }
}

/// Adds a docker target `name` on `image`, bound to a new container box of `parent` (P38):
/// [`check_add`], `create_target`, then `attach_child_box`. When the attach is refused the
/// target is deleted, best effort (it has no runs and no level names it), and the attach's error
/// is answered; a delete that fails too leaves the row unbound, which the first probe repairs
/// (P39 step 2). The add does not probe.
///
/// # Errors
/// [`check_add`]'s refusals, the create's, and the attach's.
pub async fn add_docker_target<S: TargetWrites + ?Sized>(
    store: &S,
    parent: &BoxRow,
    name: &str,
    image: &str,
) -> Result<Target> {
    let image = check_add(name, image)?;
    let target = store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: name.to_owned(),
            kind: TargetKind::Docker,
            locator: DockerLocator::new(image).to_value(),
        })
        .await?;
    let attached = store
        .attach_child_box(NewChildBox {
            id: BoxId::new(),
            parent: parent.id,
            hostname: child_hostname(name, &parent.hostname),
            target: target.id,
        })
        .await;
    match attached {
        Ok(attached) => Ok(attached.target),
        Err(err) => {
            if let Err(undo) = store.delete_target(target.id).await {
                tracing::warn!(
                    target_id = %target.id,
                    %undo,
                    "the add's rollback failed; the target stays unbound until its first probe"
                );
            }
            Err(err)
        }
    }
}

/// The locator of an ssh add of `name` on `host`, as `user`, on `port`, or why it is refused
/// (MOD-131 P12): this build drives no ssh target ([`ssh_not_linux`]), then
/// [`SshLocator::new`]'s refusals over the trimmed host and user (a blank user is none), then
/// [`target_name_refusal`]. It does not ask whether the kind runs: `ssh` runs on Linux
/// (MOD-131 M2 P30), the only build that adds one; the added target reads `unprepared` until its
/// first probe binds it.
///
/// # Errors
/// The refusals above, as [`StoreError::Constraint`].
pub fn check_add_ssh(
    name: &str,
    host: &str,
    user: Option<&str>,
    port: Option<u16>,
) -> Result<SshLocator> {
    if !cfg!(target_os = "linux") {
        return Err(StoreError::Constraint(ssh_not_linux()));
    }
    let user = user.map(str::trim).filter(|user| !user.is_empty());
    let locator = SshLocator::new(host.trim(), user, port).map_err(StoreError::Constraint)?;
    if let Some(refusal) = target_name_refusal(name) {
        return Err(StoreError::Constraint(refusal));
    }
    Ok(locator)
}

/// Adds an ssh target `name` at `locator` (MOD-131 P12): `create_target` alone. The remote box is
/// bound by the first probe, from whichever box runs it (D1); the add does not probe.
///
/// # Errors
/// The create's refusals (a taken name, the store's locator check).
pub async fn add_ssh_target<S: TargetWrites + ?Sized>(
    store: &S,
    name: &str,
    locator: &SshLocator,
) -> Result<Target> {
    store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: name.to_owned(),
            kind: TargetKind::Ssh,
            locator: locator.to_value(),
        })
        .await
}

/// The locator of an ssh_docker add of `name` on `host`, as `user`, on `port`, from `image`, or
/// why it is refused (MOD-131 M3 P46): this build drives no ssh_docker target
/// ([`ssh_not_linux`]), then [`SshLocator::new`]'s refusals over the trimmed host and user (a
/// blank user is none), then the docker add's image rule ([`image_refused`], over the trimmed
/// image), then [`target_name_refusal`]. As [`check_add_ssh`], it does not ask whether the kind
/// runs; the added target reads `unprepared` until its first probe binds it.
///
/// # Errors
/// The refusals above, as [`StoreError::Constraint`].
pub fn check_add_ssh_docker(
    name: &str,
    host: &str,
    user: Option<&str>,
    port: Option<u16>,
    image: &str,
) -> Result<SshDockerLocator> {
    if !cfg!(target_os = "linux") {
        return Err(StoreError::Constraint(ssh_not_linux()));
    }
    let user = user.map(str::trim).filter(|user| !user.is_empty());
    SshLocator::new(host.trim(), user, port).map_err(StoreError::Constraint)?;
    let image = trimmed_image(name, image)?;
    let locator =
        SshDockerLocator::new(host.trim(), user, port, image).map_err(StoreError::Constraint)?;
    if let Some(refusal) = target_name_refusal(name) {
        return Err(StoreError::Constraint(refusal));
    }
    Ok(locator)
}

/// Adds an ssh_docker target `name` at `locator` (MOD-131 M3 P46): `create_target` alone. The
/// remote machine and its container box are bound by the first probe, from whichever box runs
/// it (D1); the add does not probe.
///
/// # Errors
/// The create's refusals (a taken name, the store's locator check).
pub async fn add_ssh_docker_target<S: TargetWrites + ?Sized>(
    store: &S,
    name: &str,
    locator: &SshDockerLocator,
) -> Result<Target> {
    store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: name.to_owned(),
            kind: TargetKind::SshDocker,
            locator: locator.to_value(),
        })
        .await
}

/// The writer, or the house offline refusal.
fn writer_of(backend: &Backend) -> Result<Writer> {
    backend
        .writer()
        .ok_or_else(|| StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()))
}

/// This box's row, or the refusal that says it has never been registered.
async fn this_box(backend: &Backend, writer: &Writer) -> Result<BoxRow> {
    let unregistered = || StoreError::NotFound {
        entity: "box",
        id: "this box is not registered".to_owned(),
    };
    let here = backend.box_info().await?.ok_or_else(unregistered)?.box_id;
    WriteStore::boxes(writer)
        .await?
        .into_iter()
        .map(|record| record.row)
        .find(|row| row.id == here)
        .ok_or_else(unregistered)
}

/// Serves `Targets`, `AddDockerTarget`, `RetireTarget`, `AddSshTarget` and
/// `AddSshDockerTarget` (P37, P38, P41; MOD-131 P12, M3 P46).
///
/// - `Targets` answers [`snapshot`], online or offline.
/// - `AddDockerTarget`, `AddSshTarget` and `AddSshDockerTarget` answer `Targets` with the new
///   row in `added`.
/// - `RetireTarget` answers `Targets` on `Applied`, and `TargetsStale` on `Stale` or a target
///   gone; a target another machine manages is refused with [`target_elsewhere`] before the
///   store is asked.
/// - A write that applied is answered so even when the read after it fails ([`after_write`]).
///
/// # Errors
/// `Unreachable(DATABASE_UNREACHABLE)` for a write offline, `NotFound { entity: "box" }` for an
/// add before registration, the refusals of [`check_add`], [`check_add_ssh`] and
/// [`check_add_ssh_docker`], whatever the store reports (`target_in_use` included), and
/// `Backend` for a request that is not one of the five.
pub async fn serve(backend: &Backend, request: &StoreRequest) -> Result<StoreReply> {
    match request {
        StoreRequest::Targets => Ok(StoreReply::Targets(Box::new(
            snapshot(backend, None).await?,
        ))),
        StoreRequest::AddDockerTarget { name, image } => {
            let writer = writer_of(backend)?;
            let parent = this_box(backend, &writer).await?;
            let target = add_docker_target(&writer, &parent, name, image).await?;
            let read = snapshot(backend, Some(target.id)).await;
            Ok(StoreReply::Targets(Box::new(after_write(
                read,
                Some(target.id),
            ))))
        }
        StoreRequest::AddSshTarget {
            name,
            host,
            user,
            port,
        } => {
            let writer = writer_of(backend)?;
            let locator = check_add_ssh(name, host, user.as_deref(), *port)?;
            let target = add_ssh_target(&writer, name, &locator).await?;
            let read = snapshot(backend, Some(target.id)).await;
            Ok(StoreReply::Targets(Box::new(after_write(
                read,
                Some(target.id),
            ))))
        }
        StoreRequest::AddSshDockerTarget {
            name,
            host,
            user,
            port,
            image,
        } => {
            let writer = writer_of(backend)?;
            let locator = check_add_ssh_docker(name, host, user.as_deref(), *port, image)?;
            let target = add_ssh_docker_target(&writer, name, &locator).await?;
            let read = snapshot(backend, Some(target.id)).await;
            Ok(StoreReply::Targets(Box::new(after_write(
                read,
                Some(target.id),
            ))))
        }
        StoreRequest::RetireTarget { id, expected } => {
            let writer = writer_of(backend)?;
            let here = backend.box_info().await?.map(|info| info.box_id);
            match ReadStore::target(&writer, *id).await {
                Ok(target) => {
                    let boxes: Vec<BoxRow> = WriteStore::boxes(&writer)
                        .await?
                        .into_iter()
                        .map(|record| record.row)
                        .collect();
                    let (bound, host) = place(&target, &boxes);
                    let row = TargetRow {
                        status: target.status(bound.as_ref(), host.as_ref()),
                        target,
                        bound,
                        host,
                        why: String::new(),
                        agents: Vec::new(),
                        login: Vec::new(),
                        probed_from: None,
                    };
                    if let Some(host) = row.elsewhere(here) {
                        return Err(StoreError::Constraint(target_elsewhere(
                            &row.target.name,
                            host,
                        )));
                    }
                }
                // Gone under the question: the retire answers it as a miss below.
                Err(StoreError::NotFound {
                    entity: "target", ..
                }) => {}
                Err(other) => return Err(other),
            }
            // A target gone under the question is a miss like a spent token: the section reloads
            // without it (Boxes' `EditBox` rule).
            let applied = match writer.retire_target(*id, *expected).await {
                Ok(CasOutcome::Applied(_)) => true,
                Ok(CasOutcome::Stale(_))
                | Err(StoreError::NotFound {
                    entity: "target", ..
                }) => false,
                Err(other) => return Err(other),
            };
            let fresh = Box::new(after_write(snapshot(backend, None).await, None));
            Ok(if applied {
                StoreReply::Targets(fresh)
            } else {
                StoreReply::TargetsStale(fresh)
            })
        }
        // `try_serve` routes exactly this module's five variants here; a caller that reached
        // this arm anyway is told which request it sent.
        other => Err(StoreError::Backend(format!(
            "not a target settings request: {}",
            other.name()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_add_trims_and_refuses_in_order() {
        assert_eq!(check_add("dev", " img:1 ").expect("an image"), "img:1");
        // A leading `-` would read as an option of `docker pull` and the login line (R1 S-L4).
        for image in [
            "",
            " ",
            "a b",
            "a\u{0}b",
            &"x".repeat(IMAGE_MAX + 1),
            "-v",
            " --privileged",
        ] {
            match check_add("dev", image) {
                Err(StoreError::Constraint(message)) => {
                    assert_eq!(message, image_refused("dev"), "{image:?}");
                }
                other => panic!("{image:?} is refused: {other:?}"),
            }
        }
        assert!(check_add("dev", &"x".repeat(IMAGE_MAX)).is_ok());
        // The image is checked before the name.
        match check_add(" dev", "") {
            Err(StoreError::Constraint(message)) => assert_eq!(message, image_refused(" dev")),
            other => panic!("refused: {other:?}"),
        }
        match check_add(" dev", "img:1") {
            Err(StoreError::Constraint(message)) => {
                assert_eq!(Some(message), target_name_refusal(" dev"));
            }
            other => panic!("refused: {other:?}"),
        }
    }

    /// MOD-44 R1 S-L1: a write that applied answers as applied even when the read after it
    /// fails: no rows, the added target, and why the read failed.
    #[test]
    fn a_write_whose_read_fails_still_answers_applied() {
        let id = TargetId::new();
        let failed = after_write(
            Err(StoreError::Unreachable("the read broke".to_owned())),
            Some(id),
        );
        assert_eq!(failed.added, Some(id));
        assert!(failed.rows.is_empty());
        assert!(!failed.offline);
        let said = failed.read_failed.expect("the read's failure is named");
        assert!(said.contains("the read broke"), "{said}");

        let read = TargetsSnapshot {
            here: None,
            host: None,
            rows: Vec::new(),
            added: Some(id),
            offline: false,
            read_failed: None,
        };
        assert_eq!(after_write(Ok(read.clone()), Some(id)), read);
    }

    #[test]
    fn the_child_is_named_apart_from_its_parent() {
        assert_eq!(child_hostname("dev", "HOST"), "dev");
        assert_eq!(child_hostname("HOST", "HOST"), "HOST (container)");
    }

    #[test]
    fn age_names_the_largest_unit_and_floors_at_zero() {
        let now = DateTime::from_timestamp(1_790_000_000, 0).expect("a valid timestamp");
        let ago = |seconds: i64| age(now, now - chrono::Duration::seconds(seconds));
        assert_eq!(ago(-5), "0s");
        assert_eq!(ago(59), "59s");
        assert_eq!(ago(60), "1m");
        assert_eq!(ago(3_600), "1h");
        assert_eq!(ago(86_400 * 2), "2d");
    }

    #[test]
    fn the_sentences_name_the_target() {
        assert!(image_refused("dev").starts_with("target dev:"));
        assert_eq!(
            target_elsewhere("dev", "OTHER"),
            "target dev belongs to box OTHER; manage it there"
        );
    }
}
