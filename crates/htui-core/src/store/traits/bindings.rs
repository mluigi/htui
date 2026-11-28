//! Refusals and checks for skill, persona and MCP bindings and attachments.

use super::*;

/// The `NotFound` id of a missing version: `"{skill}/v{version}"`.
#[must_use]
pub fn skill_version_key(skill: SkillId, version: i32) -> String {
    format!("{skill}/v{version}")
}

/// MOD-127 D2: a workspace key beside another scope key.
#[must_use]
pub fn workspace_attachment_is_alone(workspace: WorkspaceId) -> String {
    format!(
        "a workspace attachment takes no other scope: workspace {workspace} was given a project, \
         item kind or phase"
    )
}

/// MOD-127 D2: an item-kind key with no project (item kinds are per project).
#[must_use]
pub fn item_kind_attachment_needs_a_project(item_kind: ItemKindId) -> String {
    format!("an item-kind attachment needs its project: item_kind {item_kind} was given none")
}

/// MOD-127 D2: an item-kind key beside a phase key.
#[must_use]
pub fn item_kind_and_phase_exclude_each_other(item_kind: ItemKindId, phase: PhaseId) -> String {
    format!(
        "an attachment names an item kind or a phase, not both: item_kind {item_kind} and \
         step_graph_phase {phase} were given"
    )
}

/// MOD-127 D2: the item kind belongs to another project.
#[must_use]
pub fn item_kind_not_in_project(item_kind: ItemKindId, project: ProjectId) -> String {
    format!("item_kind {item_kind} is not in project {project}")
}

/// D78: a phase key with no project.
#[must_use]
pub fn phase_attachment_needs_a_project(phase: PhaseId) -> String {
    format!("a phase attachment needs its project: step_graph_phase {phase} was given none")
}

/// D78: the phase's graph belongs to another project (the shape `graph_not_in_project` had,
/// before MOD-138 D12 widened that rule into [`graph_not_usable`]).
#[must_use]
pub fn phase_not_in_project(phase: PhaseId, project: ProjectId) -> String {
    format!("step_graph_phase {phase} is not in project {project}")
}

/// D78: a pin to a version the skill does not have.
#[must_use]
pub fn pin_names_no_version(skill: &str, version: i32) -> String {
    format!("toolbox_binding.pinned_version `{version}` names no version of skill `{skill}`")
}

/// D78: `position < 0`.
#[must_use]
pub fn negative_position(position: i32) -> String {
    format!("toolbox_binding.position `{position}` must be 0 or more")
}

/// D78: a qualified glob on a global row.
#[must_use]
pub fn global_glob_names_a_repo(glob: &str, repo: &str) -> String {
    format!("glob `{glob}` names repo `{repo}`, but a global attachment belongs to no project")
}

/// MOD-127 D7: a qualified glob on a workspace row.
#[must_use]
pub fn workspace_glob_names_a_repo(glob: &str, repo: &str) -> String {
    format!("glob `{glob}` names repo `{repo}`, but a workspace attachment belongs to no project")
}

/// D79 (OQ-18), verbatim.
#[must_use]
pub fn glob_names_unknown_repo(glob: &str, repo: &str, project_slug: &str) -> String {
    format!("glob `{glob}` names repo `{repo}`, which project `{project_slug}` does not have")
}

/// D78: `activation = glob` with no effective glob (the DB's glob-needs-globs check backs it).
pub const GLOB_NEEDS_GLOBS: &str =
    "an attachment with activation `glob` needs at least one glob or language";

/// MOD-127 M2 D4: an `mcp_server` attachment has no versions, so nothing to pin.
pub const MCP_BINDING_HAS_NO_VERSIONS: &str =
    "an mcp_server attachment has no versions, so it cannot be pinned";

/// MOD-127 M2 D4: an `mcp_server` attachment is `always` or `off`.
pub const MCP_BINDING_NEVER_GLOBS: &str =
    "an mcp_server attachment is `always` or `off`: there is no path to match a glob against";

/// MOD-127 M2 D4: an `mcp_server` attachment carries no globs or languages.
pub const MCP_BINDING_HAS_NO_GLOBS: &str = "an mcp_server attachment takes no globs or languages";

/// `a` or `an` before a kind's column spelling, as English reads it aloud.
pub(super) const fn kind_article(kind: BindingKind) -> &'static str {
    match kind {
        BindingKind::Skill | BindingKind::Command => "a",
        BindingKind::McpServer | BindingKind::EnvPreset => "an",
    }
}

/// MOD-127 M3 D5: an attachment of a kind without versions (every kind but `skill`) has nothing
/// to pin. For `mcp_server` it is [`MCP_BINDING_HAS_NO_VERSIONS`].
#[must_use]
pub fn binding_has_no_versions(kind: BindingKind) -> String {
    format!(
        "{} {} attachment has no versions, so it cannot be pinned",
        kind_article(kind),
        kind.as_str()
    )
}

/// MOD-127 M3 D5: an attachment of a kind without paths is `always` or `off`. For `mcp_server` it
/// is [`MCP_BINDING_NEVER_GLOBS`].
#[must_use]
pub fn binding_never_globs(kind: BindingKind) -> String {
    format!(
        "{} {} attachment is `always` or `off`: there is no path to match a glob against",
        kind_article(kind),
        kind.as_str()
    )
}

/// MOD-127 M3 D5: an attachment of a kind without paths carries no globs or languages. For
/// `mcp_server` it is [`MCP_BINDING_HAS_NO_GLOBS`].
#[must_use]
pub fn binding_has_no_globs(kind: BindingKind) -> String {
    format!(
        "{} {} attachment takes no globs or languages",
        kind_article(kind),
        kind.as_str()
    )
}

/// [`check_attachment`]'s first refusals, in its order: a workspace beside another key, then a
/// workspace that does not exist, then an item kind without a project, then an item kind with a
/// phase. Pure over `facts`, so it can stand ahead of the facts' project checks.
pub(super) fn check_key_shape(facts: &BindingFacts<'_>) -> core::result::Result<(), String> {
    let key = facts.key;
    if let Some(workspace) = key.workspace {
        if key.project.is_some() || key.item_kind.is_some() || key.phase.is_some() {
            return Err(workspace_attachment_is_alone(workspace));
        }
        if !facts.workspace_exists {
            return Err(references_no_row(
                "toolbox_binding.workspace_id",
                workspace,
                "workspace",
            ));
        }
    }
    if let Some(item_kind) = key.item_kind {
        if key.project.is_none() {
            return Err(item_kind_attachment_needs_a_project(item_kind));
        }
        if let Some(phase) = key.phase {
            return Err(item_kind_and_phase_exclude_each_other(item_kind, phase));
        }
    }
    Ok(())
}

/// D78's `Constraint` chain, in order, first refusal wins (MOD-127 D2 and D7 added 0 to 2 and the
/// workspace sentence of 6):
/// 0. the key's shape: a workspace beside another key → [`workspace_attachment_is_alone`]; an item
///    kind without a project → [`item_kind_attachment_needs_a_project`]; an item kind with a phase
///    → [`item_kind_and_phase_exclude_each_other`];
/// 1. `key.phase` without `key.project` → [`phase_attachment_needs_a_project`];
///    then a workspace that does not exist → [`references_no_row`];
/// 2. `kind_project != key.project` → [`item_kind_not_in_project`], then
///    `phase_project != key.project` → [`phase_not_in_project`];
/// 3. `pinned_version: Some(n)` not in `versions` → [`pin_names_no_version`];
/// 4. `position < 0` → [`negative_position`];
/// 5. [`canonical_globs`] → the
///    [`GlobError`](crate::model::GlobError)'s `Display` (languages, then globs);
/// 6. per canonical glob with a qualifier: global key → [`global_glob_names_a_repo`]; workspace key
///    → [`workspace_glob_names_a_repo`]; repo not in `repos` → [`glob_names_unknown_repo`];
/// 7. `Glob` with no canonical glob → [`GLOB_NEEDS_GLOBS`].
///
/// Every target but a skill (`mcp_server`, MOD-127 M2 D4; `command` and `env_preset`, M3 D5) takes
/// rules 0 to 2, then its own chain in place of 3 to 7: a target that does not exist →
/// [`references_no_row`] naming the kind's table; a pin → [`binding_has_no_versions`]; `Glob`
/// activation → [`binding_never_globs`]; globs or languages → [`binding_has_no_globs`];
/// `position < 0` → [`negative_position`]. Nothing is stored beside the attachment.
///
/// # Errors
/// The sentence.
pub fn check_attachment(
    facts: &BindingFacts<'_>,
    attachment: &Attachment,
) -> core::result::Result<StoredAttachment, String> {
    let key = facts.key;
    check_key_shape(facts)?;
    // `check_key_shape` has refused an item kind without a project, so both are `Some` or neither.
    if let (Some(item_kind), Some(project)) = (key.item_kind, key.project)
        && facts.kind_project != Some(project)
    {
        return Err(item_kind_not_in_project(item_kind, project));
    }
    if let Some(phase) = key.phase {
        let Some(project) = key.project else {
            return Err(phase_attachment_needs_a_project(phase));
        };
        if facts.phase_project != Some(project) {
            return Err(phase_not_in_project(phase, project));
        }
    }
    if key.target.kind() != BindingKind::Skill {
        return check_entry_attachment(facts, key.target, attachment);
    }
    if let Some(pin) = attachment.pinned_version
        && !facts.versions.contains(&pin)
    {
        return Err(pin_names_no_version(facts.skill_name, pin));
    }
    if attachment.position < 0 {
        return Err(negative_position(attachment.position));
    }
    let globs =
        canonical_globs(&attachment.globs, &attachment.languages).map_err(|err| err.to_string())?;
    for glob in &globs {
        let parsed = SkillGlob::parse(glob).map_err(|err| err.to_string())?;
        let Some(repo) = parsed.repo else {
            continue;
        };
        if key.project.is_none() {
            return Err(if key.workspace.is_some() {
                workspace_glob_names_a_repo(glob, &repo)
            } else {
                global_glob_names_a_repo(glob, &repo)
            });
        }
        if !facts.repos.contains(&repo) {
            return Err(glob_names_unknown_repo(glob, &repo, facts.project_slug));
        }
    }
    if attachment.activation == Activation::Glob && globs.is_empty() {
        return Err(GLOB_NEEDS_GLOBS.to_owned());
    }
    Ok(StoredAttachment {
        globs,
        languages: skill_language::normalise(&attachment.languages),
    })
}

/// [`check_attachment`]'s rules for every target but a skill (MOD-127 M2 D4, M3 D5), after the
/// key shape.
pub(super) fn check_entry_attachment(
    facts: &BindingFacts<'_>,
    target: BindingRef,
    attachment: &Attachment,
) -> core::result::Result<StoredAttachment, String> {
    let kind = target.kind();
    if !facts.target_exists {
        return Err(references_no_row(
            "toolbox_binding.ref_id",
            target.as_uuid(),
            kind.as_str(),
        ));
    }
    if attachment.pinned_version.is_some() {
        return Err(binding_has_no_versions(kind));
    }
    if attachment.activation == Activation::Glob {
        return Err(binding_never_globs(kind));
    }
    if !attachment.globs.is_empty() || !attachment.languages.is_empty() {
        return Err(binding_has_no_globs(kind));
    }
    if attachment.position < 0 {
        return Err(negative_position(attachment.position));
    }
    Ok(StoredAttachment {
        globs: Vec::new(),
        languages: Vec::new(),
    })
}

/// D6: the holder count, in the sentence the refusal carries.
///
/// The `item.kind_id` FK would refuse the delete on Postgres anyway (`0001_init.sql:313`, no
/// cascade), but with a constraint name where the PRD asks for "names what holds it".
#[must_use]
pub fn item_kind_is_held(prefix: &str, items: u64) -> String {
    format!("item_kind {prefix} is held by {items} items")
}

/// How many phases [`persona_is_bound`] names before it counts the rest.
pub(super) const BOUND_PHASES_NAMED: usize = 5;

/// MOD-26 milestone 2 D14 (I-9): `delete_persona`'s refusal while phases bind the persona. Each
/// holder is `(owner, graph name, phase name)`, named `` `<owner>/<graph>/<phase>` ``: a persona
/// is global and a graph name is unique only per scope; the owner is the project slug,
/// `workspace:<slug>` or `library` (MOD-137 D3, blueprint F8). Sorted by
/// the triple's bytes and deduplicated **here**, so both stores word it the same whatever order
/// they read in; at most five, then "and n more".
#[must_use]
pub fn persona_is_bound(name: &str, holders: &[(String, String, String)]) -> String {
    let mut holders: Vec<&(String, String, String)> = holders.iter().collect();
    holders.sort_unstable();
    holders.dedup();
    let named: Vec<String> = holders
        .iter()
        .take(BOUND_PHASES_NAMED)
        .map(|(project, graph, phase)| {
            format!("`{}`", format!("{project}/{graph}/{phase}").escape_debug())
        })
        .collect();
    let more = holders.len().saturating_sub(BOUND_PHASES_NAMED);
    let more = if more == 0 {
        String::new()
    } else {
        format!(" and {more} more")
    };
    let (noun, them) = if holders.len() == 1 {
        ("phase", "it")
    } else {
        ("phases", "them")
    };
    format!(
        "persona `{}` is bound to {} {noun} ({}{more}); clear {them} in Settings \u{203a} Kinds \
         first",
        name.escape_debug(),
        holders.len(),
        named.join(", ")
    )
}
