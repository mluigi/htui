//! Refusals for execution targets and the boxes they bind.

use super::*;

/// MOD-130 M1 P9 (blueprint B4): a target name both stores refuse, stored as given and never
/// trimmed. [`crate::model::target_name_refusal`] decides it.
#[must_use]
pub fn target_name_refused(name: &str) -> String {
    format!(
        "target.name is 1-64 characters with no control character and no leading or trailing \
         space; {name:?} is not"
    )
}

/// MOD-43 M1 P2: [`WriteStore::box_target`] asked for a container. Only a machine runs a
/// `local` target.
#[must_use]
pub fn box_target_refused(hostname: &str) -> String {
    format!("box {hostname} is a container; only a machine runs a local target")
}

/// MOD-131 M1 P9: [`WriteStore::box_target`] asked for a remote box, the machine an `ssh`
/// target reaches. No htui runs there to drive a `local` target; the `ssh` target is its way in.
#[must_use]
pub fn box_target_is_remote(hostname: &str, target: &str) -> String {
    format!("box {hostname} is reached through ssh target {target}; run there through that target")
}

/// MOD-130 M1 P9 (blueprint B6): a locator that is not an object or looks like it holds a
/// secret. `why` names the key path or the value. [`crate::model::locator_refusal`] decides it.
#[must_use]
pub fn target_locator_refused(why: &str) -> String {
    format!("a target locator holds names and addresses, never secrets: {why}")
}

/// MOD-130 M1 P9 (D2): the seeded `local` target, or a `local` kind, refused by every writer.
#[must_use]
pub fn target_built_in() -> String {
    "the local target is built in; it cannot be created, edited, retired or deleted".to_owned()
}

/// MOD-130 M1 P9 (blueprint B4): `uq_target_name`, in the house form of a unique name, decided
/// in code before the statement on both stores.
#[must_use]
pub fn target_name_taken(name: &str) -> String {
    format!("target.name `{name}` is taken")
}

/// MOD-130 M1 P9 (D14): a retired target takes no new binding or level.
#[must_use]
pub fn target_retired(name: &str) -> String {
    format!("target {name} is retired")
}

/// MOD-130 M1 P9 (blueprint B10): only a `docker` target runs in a container under a machine of
/// this user, so only one takes a child box there. An `ssh_docker` target's container is bound
/// with its remote machine instead (MOD-131 M3 F3), and its sentence says so.
#[must_use]
pub fn target_takes_no_container(name: &str, kind: crate::model::TargetKind) -> String {
    if kind == crate::model::TargetKind::SshDocker {
        return format!(
            "only a docker target takes a container box under a machine; {name} is ssh_docker, \
             whose container is bound with its remote machine when it is probed"
        );
    }
    format!("only a docker target takes a container box; {name} is {kind}")
}

/// MOD-131 M1 P9: only an `ssh` target reaches a machine of its own, so only one takes a remote
/// box.
#[must_use]
pub fn target_takes_no_machine(name: &str, kind: crate::model::TargetKind) -> String {
    format!("only an ssh target takes a remote machine box; {name} is {kind}")
}

/// MOD-131 M3 P37: only an `ssh_docker` target runs in a container on a remote machine, so only
/// one takes a remote machine and its container.
#[must_use]
pub fn target_takes_no_remote_container(name: &str, kind: crate::model::TargetKind) -> String {
    format!("only an ssh_docker target takes a remote machine and its container; {name} is {kind}")
}

/// MOD-131 M1 P9: a remote box is always a new one. A stored box (a registered machine, this
/// box included, or a container) is never bound to an `ssh` target.
#[must_use]
pub fn box_not_a_remote(id: BoxId) -> String {
    format!("box {id} exists; an ssh target is bound to a new remote box, never a stored one")
}

/// MOD-130 M1 P9: a target is bound to one box; a second box is refused, never swapped in.
#[must_use]
pub fn target_bound_elsewhere(name: &str, other: BoxId) -> String {
    format!("target {name} is bound to box {other}")
}

/// MOD-130 M1 (blueprint B10): one target per container box, so two targets never share and
/// overwrite one probe.
#[must_use]
pub fn box_bound_to_other_target(child: BoxId, other_name: &str) -> String {
    format!("box {child} is bound to target {other_name}")
}

/// MOD-130 M1 P9 (D12): a container is a child of a machine, never of another container.
#[must_use]
pub fn child_box_needs_a_machine(parent: BoxId) -> String {
    format!("box {parent} is a container; a child box needs a machine parent")
}

/// MOD-130 M1 P9 (D12): a child box id that is stored as something else than a container of
/// this parent.
#[must_use]
pub fn box_not_a_child_of(child: BoxId, parent: BoxId) -> String {
    format!("box {child} exists and is not a container of box {parent}")
}

/// MOD-130 M1 (blueprint B4): a child box needs a hostname, decided before any read.
#[must_use]
pub fn box_hostname_is_blank() -> String {
    "box.hostname must not be blank".to_owned()
}

/// MOD-130 M1 P9 (D14): a target a level or the Settings default names cannot be retired or
/// deleted. `users` are the labels of [`target_user_project`], [`target_user_graph`],
/// [`target_user_item`] and [`TARGET_USER_DEFAULT`]; they are deduplicated and sorted by bytes
/// here (blueprint B5), so both stores answer the same sentence.
#[must_use]
pub fn target_in_use(name: &str, users: &[String]) -> String {
    let mut users: Vec<&str> = users.iter().map(String::as_str).collect();
    users.sort_unstable();
    users.dedup();
    format!(
        "target {name} is used by {}; set them to inherit or another target first",
        users.join(", ")
    )
}

/// MOD-130 M1 P9 (D14): a target with run history is never deleted; it is retired.
#[must_use]
pub fn target_has_runs(name: &str, runs: u64) -> String {
    format!("target {name} has {runs} run(s); retire it instead")
}

/// MOD-131 M1: an `ssh` target bound to its remote box is never deleted; it is retired, so the
/// box stays remote and out of dispatch.
#[must_use]
pub fn target_has_remote_box(name: &str) -> String {
    format!("target {name} is bound to its remote box; retire it instead")
}

/// MOD-130 M1 (blueprint B11): [`WriteStore::set_default_target`]'s refusal of a clear with no
/// token, decided before any read.
pub const DEFAULT_TARGET_CLEAR_NEEDS_A_TOKEN: &str =
    "clearing the default target needs the row's updated_at";

/// MOD-130 M1 P9 (blueprint B5): the in-use label of the Settings default.
pub const TARGET_USER_DEFAULT: &str = "Settings default";

/// MOD-130 M1 P9 (blueprint B5): the in-use label of a project row, `project <slug>`, or of a
/// workspace's scope row, `workspace <slug without @>` (D5).
#[must_use]
pub fn target_user_project(slug: &str) -> String {
    match slug.strip_prefix('@') {
        Some(workspace) => format!("workspace {workspace}"),
        None => format!("project {slug}"),
    }
}

/// MOD-130 M1 P9 (blueprint B5): the in-use label of a workflow, `workflow <name> of project
/// <slug>`, `of workspace <slug>` or `in the library`. `project` is the owning project's slug
/// (a scope row's reads as its workspace); `workspace` the owning workspace's slug.
#[must_use]
pub fn target_user_graph(name: &str, project: Option<&str>, workspace: Option<&str>) -> String {
    match (workspace, project) {
        (Some(workspace), _) => format!("workflow {name} of workspace {workspace}"),
        (None, Some(slug)) => match slug.strip_prefix('@') {
            Some(workspace) => format!("workflow {name} of workspace {workspace}"),
            None => format!("workflow {name} of project {slug}"),
        },
        (None, None) => format!("workflow {name} in the library"),
    }
}

/// MOD-130 M1 P9 (blueprint B5): the in-use label of an item, `item <key> of project <slug>`;
/// a workspace-owned item's slug is its scope row's without the `@`.
#[must_use]
pub fn target_user_item(key: &str, project: &str) -> String {
    format!(
        "item {key} of project {}",
        project.strip_prefix('@').unwrap_or(project)
    )
}

/// MOD-150 M3 D3: how a [`DocumentRef`] is named in a refusal: `"{owner} {kind}"`, plus
/// `" v{n}"` when a version is named.
#[must_use]
pub fn document_ref_label(to: &DocumentRef) -> String {
    match to.version {
        Some(version) => format!("{} {} v{version}", to.owner, to.kind),
        None => format!("{} {}", to.owner, to.kind),
    }
}
