//! Commands of the toolbox (MOD-127 M3 D3, D6): the record, its refusals, and the pure resolution
//! of which commands apply to a step.
//!
//! A command is one row (no versions), attached by `toolbox_binding` rows of `kind = 'command'` at
//! the same five levels a skill uses. Its body is a named instruction the prompt inlines, so the
//! person (or an item) can call it as `/<name>`. Edits are a compare-and-set on `updated_at`, the
//! `mcp_server` precedent.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::model::ids::{CommandId, UserId};
use crate::model::skill::{Activation, BindingLevel, resolve_most_specific, validate_name};
use crate::store::traits::has_nul;

/// The longest `command.body`, in bytes (MOD-127 M3 D3): a command is inlined into the prompt
/// whole and never trimmed, so its size is bounded on write.
pub const COMMAND_BODY_MAX: usize = 32 * 1024;

/// The refusal of a body that is empty or only whitespace.
pub const BLANK_COMMAND_BODY: &str = "a command needs a body";

/// A `command` row (MOD-127 M3 D3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    /// `command.id`.
    pub id: CommandId,
    /// `command.name`: the skill name rule ([`validate_command_name`]), unique. The agent is told
    /// to follow the body when it reads `/<name>`.
    pub name: String,
    /// `command.description`, the picker's one-liner; may be empty.
    pub description: String,
    /// `command.body`: the instruction, at most [`COMMAND_BODY_MAX`] bytes.
    pub body: String,
    /// `command.created_by`.
    pub created_by: UserId,
    /// `command.created_at`.
    pub created_at: DateTime<Utc>,
    /// `command.updated_at`, the compare-and-set token.
    pub updated_at: DateTime<Utc>,
}

/// Arguments of `WriteStore::create_command`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewCommand {
    /// `command.id`, minted client-side as a UUIDv7.
    pub id: CommandId,
    /// `command.name`; must pass [`validate_command_name`].
    pub name: String,
    /// `command.description`.
    pub description: String,
    /// `command.body`.
    pub body: String,
    /// `command.created_by`.
    pub created_by: UserId,
}

/// Edit passed to `WriteStore::update_command`; `None` leaves the column.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandPatch {
    /// A rename; must pass [`validate_command_name`] and be free.
    pub name: Option<String>,
    /// `command.description`.
    pub description: Option<String>,
    /// `command.body`.
    pub body: Option<String>,
}

impl CommandPatch {
    /// `command` as it stands once this patch is applied (every `Some` replaces its column). The
    /// stamps and the id are the store's.
    pub fn apply(self, command: &mut Command) {
        let Self {
            name,
            description,
            body,
        } = self;
        if let Some(name) = name {
            command.name = name;
        }
        if let Some(description) = description {
            command.description = description;
        }
        if let Some(body) = body {
            command.body = body;
        }
    }
}

/// Whether `name` may be stored as a `command.name`: the skill rule (1-64 bytes of `[a-z0-9-]`,
/// no leading, trailing or doubled hyphen). [`invalid_command_name`] phrases the refusal.
#[must_use]
pub fn validate_command_name(name: &str) -> bool {
    validate_name(name)
}

/// The refusal for a name [`validate_command_name`] refuses.
#[must_use]
pub fn invalid_command_name(name: &str) -> String {
    format!(
        "command.name `{}` must be 1-64 of a-z, 0-9 and single inner hyphens",
        name.escape_debug()
    )
}

/// The refusal of a body: blank, then a NUL, then longer than [`COMMAND_BODY_MAX`]. The sentences
/// never quote the body.
#[must_use]
pub fn command_body_refusal(body: &str) -> Option<String> {
    if body.trim().is_empty() {
        return Some(BLANK_COMMAND_BODY.to_owned());
    }
    if body.contains('\0') {
        return Some(has_nul("command.body"));
    }
    if body.len() > COMMAND_BODY_MAX {
        return Some(format!(
            "command.body is {} bytes, more than the {COMMAND_BODY_MAX} a command may hold",
            body.len()
        ));
    }
    None
}

/// The one refusal chain `create` and `update` share, in order: name, description, body.
fn refusal(name: &str, description: &str, body: &str) -> Option<String> {
    if !validate_command_name(name) {
        return Some(invalid_command_name(name));
    }
    if description.contains('\0') {
        return Some(has_nul("command.description"));
    }
    command_body_refusal(body)
}

/// `create_command`'s input refusal (MOD-127 M3 D3), the sentence both stores give.
#[must_use]
pub fn new_command_refusal(new: &NewCommand) -> Option<String> {
    refusal(&new.name, &new.description, &new.body)
}

/// `update_command`'s input refusal: the rules of [`new_command_refusal`] over `current` with
/// `patch` applied.
#[must_use]
pub fn command_patch_refusal(current: &Command, patch: &CommandPatch) -> Option<String> {
    let mut next = current.clone();
    patch.clone().apply(&mut next);
    refusal(&next.name, &next.description, &next.body)
}

/// One attachment of a command that applies to a step, before the most specific wins: the joined
/// command, the level the row sits at and its activation. Not a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandCandidate {
    /// The attached command.
    pub command: Command,
    /// The level of the attachment.
    pub level: BindingLevel,
    /// The attachment's activation: `always` or `off` (`glob` is refused for a command).
    pub activation: Activation,
}

/// A command the step resolved (MOD-127 M3 D6): the winning attachment's command, level and
/// activation. An `off` winner is kept, `active: false`, so the step record can show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundCommand {
    /// The command, as stored now.
    pub command: Command,
    /// The level of the attachment that won.
    pub level: BindingLevel,
    /// The winning attachment's activation.
    pub activation: Activation,
    /// Whether the command is rendered: `activation` is not `off`.
    pub active: bool,
}

/// MOD-127 M3 D6: `resolve_mcp`'s rule for commands. Per command the candidate at the most
/// specific level wins whole; an `off` winner hides it and is returned inactive; the result is
/// ordered by name bytes. A tie at one level keeps the first in input order.
#[must_use]
pub fn resolve_commands(candidates: &[CommandCandidate]) -> Vec<BoundCommand> {
    resolve_most_specific(
        candidates
            .iter()
            .map(|candidate| (&candidate.command, candidate.level, candidate.activation)),
        |command| command.id,
        |command| command.name.as_str(),
    )
    .into_iter()
    .map(|resolved| BoundCommand {
        command: resolved.record.clone(),
        level: resolved.level,
        activation: resolved.activation,
        active: resolved.active,
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::skill::{Attachment, BindingKey, BindingRef};
    use crate::store::traits::{BindingFacts, check_attachment};

    fn new_command(name: &str) -> NewCommand {
        NewCommand {
            id: CommandId::new(),
            name: name.to_owned(),
            description: String::new(),
            body: "Review the diff for correctness.".to_owned(),
            created_by: UserId::new(),
        }
    }

    fn stored(name: &str) -> Command {
        let new = new_command(name);
        Command {
            id: new.id,
            name: new.name,
            description: new.description,
            body: new.body,
            created_by: new.created_by,
            created_at: DateTime::UNIX_EPOCH,
            updated_at: DateTime::UNIX_EPOCH,
        }
    }

    fn candidate(
        command: &Command,
        level: BindingLevel,
        activation: Activation,
    ) -> CommandCandidate {
        CommandCandidate {
            command: command.clone(),
            level,
            activation,
        }
    }

    #[test]
    fn a_name_follows_the_skill_rule() {
        for good in ["review", "a", "fix-tests-2", &"a".repeat(64)] {
            assert!(validate_command_name(good), "{good} must be accepted");
            assert_eq!(new_command_refusal(&new_command(good)), None, "{good}");
        }
        for bad in [
            "",
            "Review",
            "-review",
            "review-",
            "re--view",
            "re_view",
            "re view",
            "re.view",
            "r\u{e9}",
            &"a".repeat(65),
        ] {
            assert!(!validate_command_name(bad), "{bad:?} must be refused");
            let sentence = new_command_refusal(&new_command(bad)).expect("refused");
            assert_eq!(sentence, invalid_command_name(bad));
            assert!(sentence.starts_with("command.name"), "{sentence}");
        }
    }

    #[test]
    fn a_body_must_say_something() {
        for blank in ["", "   ", "\n\t "] {
            let mut command = new_command("review");
            command.body = blank.to_owned();
            assert_eq!(
                new_command_refusal(&command).as_deref(),
                Some(BLANK_COMMAND_BODY)
            );
        }
    }

    #[test]
    fn a_body_with_a_nul_is_refused() {
        let mut command = new_command("review");
        command.body = "a\0b".to_owned();
        assert_eq!(new_command_refusal(&command), Some(has_nul("command.body")));
        let mut command = new_command("review");
        command.description = "a\0b".to_owned();
        assert_eq!(
            new_command_refusal(&command),
            Some(has_nul("command.description"))
        );
    }

    #[test]
    fn a_body_longer_than_the_cap_is_refused() {
        let mut command = new_command("review");
        command.body = "x".repeat(COMMAND_BODY_MAX);
        assert_eq!(new_command_refusal(&command), None, "the cap itself fits");
        command.body.push('x');
        let sentence = new_command_refusal(&command).expect("refused");
        assert!(
            sentence.contains(&COMMAND_BODY_MAX.to_string()),
            "{sentence}"
        );
        assert!(
            !sentence.contains("xxx"),
            "the body is never quoted: {sentence}"
        );
        // The cap counts bytes, not characters.
        command.body = "\u{e9}".repeat(COMMAND_BODY_MAX / 2 + 1);
        assert!(new_command_refusal(&command).is_some());
    }

    #[test]
    fn a_patch_is_judged_against_the_record_it_lands_on() {
        let current = stored("review");
        // A blank body leaves a command that says nothing.
        let patch = CommandPatch {
            body: Some("  ".to_owned()),
            ..CommandPatch::default()
        };
        assert_eq!(
            command_patch_refusal(&current, &patch).as_deref(),
            Some(BLANK_COMMAND_BODY)
        );
        // A rename is held to the name rule.
        let patch = CommandPatch {
            name: Some("Bad Name".to_owned()),
            ..CommandPatch::default()
        };
        assert_eq!(
            command_patch_refusal(&current, &patch),
            Some(invalid_command_name("Bad Name"))
        );
        // A patch that only renames keeps the stored body.
        let patch = CommandPatch {
            name: Some("review-2".to_owned()),
            ..CommandPatch::default()
        };
        assert_eq!(command_patch_refusal(&current, &patch), None);
        // A broken stored record is judged as it would land: an empty patch does not mend it.
        let mut broken = current.clone();
        broken.body = String::new();
        assert!(command_patch_refusal(&broken, &CommandPatch::default()).is_some());
        let patch = CommandPatch {
            body: Some("Now it says something.".to_owned()),
            ..CommandPatch::default()
        };
        assert_eq!(command_patch_refusal(&broken, &patch), None);
        // `apply` replaces every `Some` and nothing else.
        let mut applied = current.clone();
        CommandPatch {
            description: Some("d".to_owned()),
            body: Some("b".to_owned()),
            ..CommandPatch::default()
        }
        .apply(&mut applied);
        assert_eq!(applied.name, current.name);
        assert_eq!(applied.description, "d");
        assert_eq!(applied.body, "b");
    }

    #[test]
    fn most_specific_level_wins_whole() {
        let review = stored("review");
        let rows = [
            candidate(&review, BindingLevel::Global, Activation::Always),
            candidate(&review, BindingLevel::Phase, Activation::Always),
            candidate(&review, BindingLevel::Project, Activation::Always),
        ];
        let bound = resolve_commands(&rows);
        assert_eq!(bound.len(), 1, "one entry per command");
        assert_eq!(bound[0].level, BindingLevel::Phase);
        assert!(bound[0].active);
        let mut reversed = rows.to_vec();
        reversed.reverse();
        assert_eq!(resolve_commands(&reversed), bound);
        for (wins, loses) in [
            (BindingLevel::Workspace, BindingLevel::Global),
            (BindingLevel::Project, BindingLevel::Workspace),
            (BindingLevel::ItemKind, BindingLevel::Project),
            (BindingLevel::Phase, BindingLevel::ItemKind),
        ] {
            let bound = resolve_commands(&[
                candidate(&review, loses, Activation::Always),
                candidate(&review, wins, Activation::Always),
            ]);
            assert_eq!(bound[0].level, wins);
        }
        // A tie at one level keeps the first in input order.
        let mut first = review.clone();
        first.description = "first".to_owned();
        let mut second = review.clone();
        second.description = "second".to_owned();
        let bound = resolve_commands(&[
            candidate(&first, BindingLevel::Project, Activation::Always),
            candidate(&second, BindingLevel::Project, Activation::Always),
        ]);
        assert_eq!(bound[0].command.description, "first");
    }

    #[test]
    fn off_at_a_more_specific_level_hides_it() {
        let review = stored("review");
        let bound = resolve_commands(&[
            candidate(&review, BindingLevel::Global, Activation::Always),
            candidate(&review, BindingLevel::Phase, Activation::Off),
        ]);
        assert_eq!(bound.len(), 1);
        assert_eq!(bound[0].level, BindingLevel::Phase);
        assert_eq!(bound[0].activation, Activation::Off);
        assert!(!bound[0].active, "the broader always does not show through");
        assert_eq!(bound[0].command, review);
        let bound = resolve_commands(&[
            candidate(&review, BindingLevel::Global, Activation::Off),
            candidate(&review, BindingLevel::Project, Activation::Always),
        ]);
        assert!(bound[0].active);
    }

    #[test]
    fn output_orders_by_name_bytes() {
        let names = ["zed", "Beta", "alpha", "a-b", "a_b", "a1"];
        let rows: Vec<CommandCandidate> = names
            .iter()
            .map(|name| {
                let mut command = stored("x");
                command.name = (*name).to_owned();
                candidate(&command, BindingLevel::Global, Activation::Always)
            })
            .collect();
        let order: Vec<String> = resolve_commands(&rows)
            .into_iter()
            .map(|bound| bound.command.name)
            .collect();
        let mut expected: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        expected.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        assert_eq!(order, expected);
        assert_eq!(order[0], "Beta");
    }

    fn facts(key: BindingKey) -> BindingFacts<'static> {
        BindingFacts {
            key,
            phase_project: None,
            workspace_exists: true,
            kind_project: None,
            skill_name: "",
            versions: &[],
            repos: &[],
            project_slug: "",
            target_exists: true,
        }
    }

    fn attachment(activation: Activation) -> Attachment {
        Attachment {
            pinned_version: None,
            position: 0,
            activation,
            globs: vec![],
            languages: vec![],
        }
    }

    #[test]
    fn pin_glob_and_languages_are_refused_for_a_command_and_a_preset_binding() {
        use crate::model::ids::EnvPresetId;
        use crate::store::traits::{
            binding_has_no_globs, binding_has_no_versions, binding_never_globs,
        };
        for target in [
            BindingRef::Command(CommandId::new()),
            BindingRef::EnvPreset(EnvPresetId::new()),
        ] {
            let kind = target.kind();
            let key = BindingKey::global(target);
            for activation in [Activation::Always, Activation::Off] {
                let stored =
                    check_attachment(&facts(key), &attachment(activation)).expect("accepted");
                assert!(stored.globs.is_empty() && stored.languages.is_empty());
            }
            let mut pinned = attachment(Activation::Always);
            pinned.pinned_version = Some(1);
            assert_eq!(
                check_attachment(&facts(key), &pinned),
                Err(binding_has_no_versions(kind))
            );
            assert_eq!(
                check_attachment(&facts(key), &attachment(Activation::Glob)),
                Err(binding_never_globs(kind))
            );
            let mut globbed = attachment(Activation::Always);
            globbed.globs = vec!["**/*.rs".to_owned()];
            assert_eq!(
                check_attachment(&facts(key), &globbed),
                Err(binding_has_no_globs(kind))
            );
            let mut languages = attachment(Activation::Always);
            languages.languages = vec!["rust".to_owned()];
            assert_eq!(
                check_attachment(&facts(key), &languages),
                Err(binding_has_no_globs(kind))
            );
            let mut positioned = attachment(Activation::Always);
            positioned.position = 7;
            assert!(check_attachment(&facts(key), &positioned).is_ok());
            positioned.position = -1;
            assert!(check_attachment(&facts(key), &positioned).is_err());
            // A target that is not there names its own table.
            let mut absent = facts(key);
            absent.target_exists = false;
            let sentence =
                check_attachment(&absent, &attachment(Activation::Always)).expect_err("refused");
            assert!(
                sentence.contains(&target.as_uuid().to_string()),
                "{sentence}"
            );
            assert!(sentence.ends_with(kind.as_str()), "{sentence}");
        }
    }

    #[test]
    fn the_kind_sentences_read_as_english_and_keep_the_server_ones() {
        use crate::model::skill::BindingKind;
        use crate::store::traits::{
            MCP_BINDING_HAS_NO_GLOBS, MCP_BINDING_HAS_NO_VERSIONS, MCP_BINDING_NEVER_GLOBS,
            binding_has_no_globs, binding_has_no_versions, binding_never_globs,
        };
        assert_eq!(
            binding_has_no_versions(BindingKind::McpServer),
            MCP_BINDING_HAS_NO_VERSIONS
        );
        assert_eq!(
            binding_never_globs(BindingKind::McpServer),
            MCP_BINDING_NEVER_GLOBS
        );
        assert_eq!(
            binding_has_no_globs(BindingKind::McpServer),
            MCP_BINDING_HAS_NO_GLOBS
        );
        assert_eq!(
            binding_has_no_versions(BindingKind::Command),
            "a command attachment has no versions, so it cannot be pinned"
        );
        assert_eq!(
            binding_has_no_globs(BindingKind::EnvPreset),
            "an env_preset attachment takes no globs or languages"
        );
    }
}
