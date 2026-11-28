//! Refusals for skills and their bodies.

use super::*;

/// MOD-9 D71: a name [`validate_name`] refuses.
#[must_use]
pub fn invalid_skill_name(name: &str) -> String {
    format!(
        "skill.name `{}` must be 1-64 of a-z, 0-9 and single inner hyphens",
        name.escape_debug()
    )
}

/// MOD-9 D77 (OQ-20): a blank body renders an empty `<skill>` block that costs tokens and says
/// nothing.
pub const BLANK_SKILL_BODY: &str = "a skill needs text";

/// A `text` column Postgres cannot hold (`22021`), refused by rule on both stores.
#[must_use]
pub fn has_nul(column: &str) -> String {
    format!("{column} must not contain a NUL character")
}

/// D77: why a body may not be stored — blank first, then a NUL (`skill_version.body`).
#[must_use]
pub fn skill_body_refusal(body: &str) -> Option<String> {
    if body.trim().is_empty() {
        return Some(BLANK_SKILL_BODY.to_owned());
    }
    body.contains('\0').then(|| has_nul("skill_version.body"))
}

/// D71, D77: `create_skill`'s input, in order: name, description NUL (`skill.description`), body.
#[must_use]
pub fn new_skill_refusal(name: &str, description: &str, body: &str) -> Option<String> {
    if !validate_name(name) {
        return Some(invalid_skill_name(name));
    }
    if description.contains('\0') {
        return Some(has_nul("skill.description"));
    }
    skill_body_refusal(body)
}

/// D76: `update_skill`'s input: the name (if any), then the description's NUL (if any).
#[must_use]
pub fn skill_patch_refusal(patch: &SkillPatch) -> Option<String> {
    if let Some(name) = &patch.name
        && !validate_name(name)
    {
        return Some(invalid_skill_name(name));
    }
    patch
        .description
        .as_deref()
        .is_some_and(|description| description.contains('\0'))
        .then(|| has_nul("skill.description"))
}
