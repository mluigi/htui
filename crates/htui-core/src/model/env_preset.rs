//! Environment presets of the toolbox (MOD-127 M3 D4, D6): the record, its refusals, and the pure
//! resolution of which presets apply to a step.
//!
//! A preset is one row (no versions): a named list of environment variables the agent process of
//! an item step starts with. It is attached by `toolbox_binding` rows of `kind = 'env_preset'` at
//! the same five levels a skill uses, and resolves **per preset**; the key-level merge of the
//! winners happens at launch (D7). A value is a literal or a project secret held **by reference**
//! ([`EnvValue::Secret`] names it), so the record carries names, never secret values (`R-SEC-2`).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::model::ids::{EnvPresetId, UserId};
use crate::model::mcp::{EnvValue, is_env_name, pairs_refusal};
use crate::model::skill::{Activation, BindingLevel, resolve_most_specific};
use crate::store::traits::has_nul;

/// The longest `env_preset.name`, in bytes.
pub const ENV_PRESET_NAME_MAX: usize = 32;

/// The refusal of a preset with no entry: it would set nothing.
pub const ENV_PRESET_NEEDS_AN_ENTRY: &str = "an env_preset needs at least one entry";

/// An `env_preset` row (MOD-127 M3 D4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvPreset {
    /// `env_preset.id`.
    pub id: EnvPresetId,
    /// `env_preset.name`: `^[a-z][a-z0-9_-]{0,31}$`, unique.
    pub name: String,
    /// `env_preset.description`, the picker's one-liner; may be empty.
    pub description: String,
    /// The variables, in order: at least one, each key an environment name listed once.
    pub entries: Vec<(String, EnvValue)>,
    /// `env_preset.created_by`.
    pub created_by: UserId,
    /// `env_preset.created_at`.
    pub created_at: DateTime<Utc>,
    /// `env_preset.updated_at`, the compare-and-set token.
    pub updated_at: DateTime<Utc>,
}

/// Arguments of `WriteStore::create_env_preset`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewEnvPreset {
    /// `env_preset.id`, minted client-side as a UUIDv7.
    pub id: EnvPresetId,
    /// `env_preset.name`; must pass [`validate_env_preset_name`].
    pub name: String,
    /// `env_preset.description`.
    pub description: String,
    /// See [`EnvPreset::entries`].
    pub entries: Vec<(String, EnvValue)>,
    /// `env_preset.created_by`.
    pub created_by: UserId,
}

/// Edit passed to `WriteStore::update_env_preset`; `None` leaves the column.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvPresetPatch {
    /// A rename; must pass [`validate_env_preset_name`] and be free.
    pub name: Option<String>,
    /// `env_preset.description`.
    pub description: Option<String>,
    /// `env_preset.entries`, replaced whole.
    pub entries: Option<Vec<(String, EnvValue)>>,
}

impl EnvPresetPatch {
    /// `preset` as it stands once this patch is applied (every `Some` replaces its column). The
    /// stamps and the id are the store's.
    pub fn apply(self, preset: &mut EnvPreset) {
        let Self {
            name,
            description,
            entries,
        } = self;
        if let Some(name) = name {
            preset.name = name;
        }
        if let Some(description) = description {
            preset.description = description;
        }
        if let Some(entries) = entries {
            preset.entries = entries;
        }
    }
}

/// Whether `name` may be stored as an `env_preset.name`: the MCP server rule,
/// `^[a-z][a-z0-9_-]{0,31}$` (no name is reserved). [`invalid_env_preset_name`] phrases the
/// refusal.
#[must_use]
pub fn validate_env_preset_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && name.len() <= ENV_PRESET_NAME_MAX
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// The refusal for a name [`validate_env_preset_name`] refuses.
#[must_use]
pub fn invalid_env_preset_name(name: &str) -> String {
    format!(
        "env_preset.name `{}` must start with a-z and be 1-{ENV_PRESET_NAME_MAX} of a-z, 0-9, `_` \
         and `-`",
        name.escape_debug()
    )
}

/// The one refusal chain `create` and `update` share, in order: name, description, at least one
/// entry, then each entry by the rules an MCP server's env follows (an environment name, not the
/// reserved prefix, listed once, no literal under a secret-looking key, a reference that names
/// something).
fn refusal(name: &str, description: &str, entries: &[(String, EnvValue)]) -> Option<String> {
    if !validate_env_preset_name(name) {
        return Some(invalid_env_preset_name(name));
    }
    if description.contains('\0') {
        return Some(has_nul("env_preset.description"));
    }
    if entries.is_empty() {
        return Some(ENV_PRESET_NEEDS_AN_ENTRY.to_owned());
    }
    pairs_refusal("env_preset", "env", entries, is_env_name, false)
}

/// `create_env_preset`'s input refusal (MOD-127 M3 D4), the sentence both stores give.
#[must_use]
pub fn new_env_preset_refusal(new: &NewEnvPreset) -> Option<String> {
    refusal(&new.name, &new.description, &new.entries)
}

/// `update_env_preset`'s input refusal: the rules of [`new_env_preset_refusal`] over `current`
/// with `patch` applied.
#[must_use]
pub fn env_preset_patch_refusal(current: &EnvPreset, patch: &EnvPresetPatch) -> Option<String> {
    let mut next = current.clone();
    patch.clone().apply(&mut next);
    refusal(&next.name, &next.description, &next.entries)
}

/// One attachment of a preset that applies to a step, before the most specific wins: the joined
/// preset, the level the row sits at and its activation. Not a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvPresetCandidate {
    /// The attached preset.
    pub preset: EnvPreset,
    /// The level of the attachment.
    pub level: BindingLevel,
    /// The attachment's activation: `always` or `off` (`glob` is refused for a preset).
    pub activation: Activation,
}

/// A preset the step resolved (MOD-127 M3 D6): the winning attachment's preset, level and
/// activation. An `off` winner is kept, `active: false`, so the step record can show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundEnvPreset {
    /// The preset, as stored now.
    pub preset: EnvPreset,
    /// The level of the attachment that won.
    pub level: BindingLevel,
    /// The winning attachment's activation.
    pub activation: Activation,
    /// Whether the preset applies: `activation` is not `off`.
    pub active: bool,
}

/// MOD-127 M3 D6: `resolve_mcp`'s rule **per preset**. The candidate at the most specific level
/// wins whole; an `off` winner hides it and is returned inactive; the result is ordered by name
/// bytes. A tie at one level keeps the first in input order. Which preset sets a key when two
/// set it is the launch's merge (D7), not this.
#[must_use]
pub fn resolve_env_presets(candidates: &[EnvPresetCandidate]) -> Vec<BoundEnvPreset> {
    resolve_most_specific(
        candidates
            .iter()
            .map(|candidate| (&candidate.preset, candidate.level, candidate.activation)),
        |preset| preset.id,
        |preset| preset.name.as_str(),
    )
    .into_iter()
    .map(|resolved| BoundEnvPreset {
        preset: resolved.record.clone(),
        level: resolved.level,
        activation: resolved.activation,
        active: resolved.active,
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::mcp::SECRET_WORDS;
    use crate::secret::RESERVED_PREFIX;

    fn literal(key: &str, value: &str) -> (String, EnvValue) {
        (key.to_owned(), EnvValue::Literal(value.to_owned()))
    }

    fn new_preset(name: &str) -> NewEnvPreset {
        NewEnvPreset {
            id: EnvPresetId::new(),
            name: name.to_owned(),
            description: String::new(),
            entries: vec![literal("RUST_LOG", "debug")],
            created_by: UserId::new(),
        }
    }

    fn stored(name: &str) -> EnvPreset {
        let new = new_preset(name);
        EnvPreset {
            id: new.id,
            name: new.name,
            description: new.description,
            entries: new.entries,
            created_by: new.created_by,
            created_at: DateTime::UNIX_EPOCH,
            updated_at: DateTime::UNIX_EPOCH,
        }
    }

    fn candidate(
        preset: &EnvPreset,
        level: BindingLevel,
        activation: Activation,
    ) -> EnvPresetCandidate {
        EnvPresetCandidate {
            preset: preset.clone(),
            level,
            activation,
        }
    }

    fn with_entries(entries: Vec<(String, EnvValue)>) -> NewEnvPreset {
        NewEnvPreset {
            entries,
            ..new_preset("dev")
        }
    }

    #[test]
    fn a_name_is_lowercase_letters_digits_underscore_and_hyphen_from_a_letter() {
        for good in ["dev", "a", "eu-west_2", "htui", &"a".repeat(32)] {
            assert!(validate_env_preset_name(good), "{good} must be accepted");
            assert_eq!(new_env_preset_refusal(&new_preset(good)), None, "{good}");
        }
        for bad in [
            "",
            "Dev",
            "1dev",
            "-dev",
            "_dev",
            "de v",
            "de.v",
            "d\u{e9}",
            &"a".repeat(33),
        ] {
            assert!(!validate_env_preset_name(bad), "{bad:?} must be refused");
            let sentence = new_env_preset_refusal(&new_preset(bad)).expect("refused");
            assert_eq!(sentence, invalid_env_preset_name(bad));
            assert!(sentence.starts_with("env_preset.name"), "{sentence}");
        }
    }

    #[test]
    fn a_preset_needs_at_least_one_entry() {
        assert_eq!(
            new_env_preset_refusal(&with_entries(vec![])).as_deref(),
            Some(ENV_PRESET_NEEDS_AN_ENTRY)
        );
    }

    #[test]
    fn a_description_with_a_nul_is_refused() {
        let mut preset = new_preset("dev");
        preset.description = "a\0b".to_owned();
        assert_eq!(
            new_env_preset_refusal(&preset),
            Some(has_nul("env_preset.description"))
        );
    }

    #[test]
    fn a_key_must_be_an_environment_name() {
        for good in ["REGION", "_x", "a1", "A_B_C"] {
            assert_eq!(
                new_env_preset_refusal(&with_entries(vec![literal(good, "x")])),
                None,
                "{good}"
            );
        }
        for bad in ["", "1A", "A-B", "A B", "A.B", "\u{e9}"] {
            let sentence = new_env_preset_refusal(&with_entries(vec![literal(bad, "x")]))
                .unwrap_or_else(|| panic!("{bad:?} must be refused"));
            assert!(sentence.starts_with("an env_preset env name"), "{sentence}");
            assert!(sentence.contains("not a valid name"), "{sentence}");
        }
    }

    #[test]
    fn a_key_must_not_start_with_the_reserved_prefix() {
        let lower = RESERVED_PREFIX.to_ascii_lowercase();
        for bad in [format!("{RESERVED_PREFIX}X"), format!("{lower}x")] {
            let sentence = new_env_preset_refusal(&with_entries(vec![literal(&bad, "x")]))
                .unwrap_or_else(|| panic!("{bad:?} must be refused"));
            assert!(sentence.contains("reserved prefix"), "{sentence}");
            assert!(sentence.starts_with("an env_preset env name"), "{sentence}");
        }
    }

    #[test]
    fn a_key_listed_twice_is_refused() {
        let sentence = new_env_preset_refusal(&with_entries(vec![
            literal("REGION", "eu"),
            literal("REGION", "us"),
        ]))
        .expect("refused");
        assert_eq!(sentence, "an env_preset env name `REGION` is listed twice");
        // Environment names are case-sensitive.
        assert_eq!(
            new_env_preset_refusal(&with_entries(vec![
                literal("REGION", "eu"),
                literal("region", "us"),
            ])),
            None
        );
    }

    #[test]
    fn a_literal_under_a_secret_looking_key_is_refused() {
        for word in SECRET_WORDS {
            for key in [
                format!("MY_{}_X", word.to_ascii_uppercase()),
                format!("my_{word}_x"),
            ] {
                let sentence =
                    new_env_preset_refusal(&with_entries(vec![literal(&key, "sentinel-value")]))
                        .unwrap_or_else(|| panic!("`{key}` must be refused as a literal"));
                assert!(sentence.contains("secret reference"), "{sentence}");
                assert!(!sentence.contains("sentinel-value"), "{sentence}");
                // The same key holding a reference is fine.
                assert_eq!(
                    new_env_preset_refusal(&with_entries(vec![(
                        key.clone(),
                        EnvValue::Secret("PROJECT_SECRET".to_owned()),
                    )])),
                    None,
                    "{key}"
                );
            }
        }
    }

    #[test]
    fn a_secret_reference_is_accepted_and_must_name_something() {
        let entries = vec![
            (
                "API_TOKEN".to_owned(),
                EnvValue::Secret("DOCS_TOKEN".to_owned()),
            ),
            literal("REGION", "eu"),
        ];
        assert_eq!(new_env_preset_refusal(&with_entries(entries)), None);
        for empty in ["", " ", "a\nb"] {
            let sentence = new_env_preset_refusal(&with_entries(vec![(
                "API_TOKEN".to_owned(),
                EnvValue::Secret(empty.to_owned()),
            )]))
            .unwrap_or_else(|| panic!("{empty:?} must be refused"));
            assert!(
                sentence.contains("must name a project secret"),
                "{sentence}"
            );
        }
    }

    /// MOD-127 M3 R1: the form's `@@` escape reads `KEY=@@x` back as the literal `@x`, so a
    /// reference starting with `@` could not round-trip and is refused, naming the key only.
    #[test]
    fn a_secret_reference_starting_with_at_is_refused() {
        let sentence = new_env_preset_refusal(&with_entries(vec![(
            "API_TOKEN".to_owned(),
            EnvValue::Secret("@DOCS_TOKEN".to_owned()),
        )]));
        assert_eq!(
            sentence.as_deref(),
            Some(
                "the secret reference of env `API_TOKEN` must name a project secret, not start \
                 with `@`"
            )
        );
    }

    #[test]
    fn a_literal_with_a_nul_is_refused() {
        let sentence = new_env_preset_refusal(&with_entries(vec![literal("REGION", "e\0u")]))
            .expect("refused");
        assert_eq!(sentence, has_nul("env_preset env `REGION`"));
    }

    #[test]
    fn a_patch_is_judged_against_the_record_it_lands_on() {
        let current = stored("dev");
        // Emptying the entries leaves a preset that sets nothing.
        let patch = EnvPresetPatch {
            entries: Some(vec![]),
            ..EnvPresetPatch::default()
        };
        assert_eq!(
            env_preset_patch_refusal(&current, &patch).as_deref(),
            Some(ENV_PRESET_NEEDS_AN_ENTRY)
        );
        // A rename is held to the name rule.
        let patch = EnvPresetPatch {
            name: Some("Dev".to_owned()),
            ..EnvPresetPatch::default()
        };
        assert_eq!(
            env_preset_patch_refusal(&current, &patch),
            Some(invalid_env_preset_name("Dev"))
        );
        // A rename alone keeps the stored entries.
        let patch = EnvPresetPatch {
            name: Some("dev-2".to_owned()),
            ..EnvPresetPatch::default()
        };
        assert_eq!(env_preset_patch_refusal(&current, &patch), None);
        // A broken stored record is judged as it would land.
        let mut broken = current.clone();
        broken.entries = vec![];
        assert!(env_preset_patch_refusal(&broken, &EnvPresetPatch::default()).is_some());
        // `apply` replaces every `Some` and nothing else.
        let mut applied = current.clone();
        EnvPresetPatch {
            description: Some("d".to_owned()),
            entries: Some(vec![literal("A", "1")]),
            ..EnvPresetPatch::default()
        }
        .apply(&mut applied);
        assert_eq!(applied.name, current.name);
        assert_eq!(applied.description, "d");
        assert_eq!(applied.entries, vec![literal("A", "1")]);
    }

    #[test]
    fn most_specific_level_wins_whole() {
        let dev = stored("dev");
        let rows = [
            candidate(&dev, BindingLevel::Global, Activation::Always),
            candidate(&dev, BindingLevel::Phase, Activation::Always),
            candidate(&dev, BindingLevel::Project, Activation::Always),
        ];
        let bound = resolve_env_presets(&rows);
        assert_eq!(bound.len(), 1, "one entry per preset");
        assert_eq!(bound[0].level, BindingLevel::Phase);
        assert!(bound[0].active);
        let mut reversed = rows.to_vec();
        reversed.reverse();
        assert_eq!(resolve_env_presets(&reversed), bound);
        for (wins, loses) in [
            (BindingLevel::Workspace, BindingLevel::Global),
            (BindingLevel::Project, BindingLevel::Workspace),
            (BindingLevel::ItemKind, BindingLevel::Project),
            (BindingLevel::Phase, BindingLevel::ItemKind),
        ] {
            let bound = resolve_env_presets(&[
                candidate(&dev, loses, Activation::Always),
                candidate(&dev, wins, Activation::Always),
            ]);
            assert_eq!(bound[0].level, wins);
        }
        // Two presets that set one key both resolve: the merge is the launch's.
        let mut other = stored("other");
        other.entries = dev.entries.clone();
        let bound = resolve_env_presets(&[
            candidate(&dev, BindingLevel::Global, Activation::Always),
            candidate(&other, BindingLevel::Phase, Activation::Always),
        ]);
        assert_eq!(bound.len(), 2);
    }

    #[test]
    fn off_at_a_more_specific_level_hides_it() {
        let dev = stored("dev");
        let bound = resolve_env_presets(&[
            candidate(&dev, BindingLevel::Global, Activation::Always),
            candidate(&dev, BindingLevel::Phase, Activation::Off),
        ]);
        assert_eq!(bound.len(), 1);
        assert_eq!(bound[0].level, BindingLevel::Phase);
        assert_eq!(bound[0].activation, Activation::Off);
        assert!(!bound[0].active, "the broader always does not show through");
        assert_eq!(bound[0].preset, dev);
        let bound = resolve_env_presets(&[
            candidate(&dev, BindingLevel::Global, Activation::Off),
            candidate(&dev, BindingLevel::Project, Activation::Always),
        ]);
        assert!(bound[0].active);
    }

    #[test]
    fn output_orders_by_name_bytes() {
        let names = ["zed", "Beta", "alpha", "a-b", "a_b", "a1"];
        let rows: Vec<EnvPresetCandidate> = names
            .iter()
            .map(|name| {
                let mut preset = stored("x");
                preset.name = (*name).to_owned();
                candidate(&preset, BindingLevel::Global, Activation::Always)
            })
            .collect();
        let order: Vec<String> = resolve_env_presets(&rows)
            .into_iter()
            .map(|bound| bound.preset.name)
            .collect();
        let mut expected: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        expected.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        assert_eq!(order, expected);
        assert_eq!(order[0], "Beta");
    }
}
