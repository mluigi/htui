//! The resolved prompt budget and where it came from (ANA-5 §4.4 step 1–2, §5.1; plan D101).
//!
//! T64 landed the two value types [`PromptSpec`](crate::prompt::PromptSpec) carries — a budget is
//! an **input** to the assembler, not something it resolves. T65 lands the resolution chain itself,
//! here rather than in `assemble()`, because [`crate::prompt::assemble`] is pure by contract
//! (ANA-5 invariant 2) and a settings read inside it would end that: the caller reads the rungs and
//! hands down a [`Budget`].
//!
//! [`DEFAULTS`] is plan D101's compiled-in table and is not a duplicate for its own sake.
//! `app_setting` has **no cache mirror** (`cache_migrations/0001_mirror.sql` declares no such
//! table) and **no generic reader** (`connect.rs:292-302` reads two hard-coded keys), so a box that
//! cannot reach its Postgres has no other way to learn `token_budget`; and `SEEDED_SETTINGS` is
//! typed `[(&str, i32); 2]`, which cannot express `prompt_reserve_fraction = 0.10` at all. The two
//! are pinned equal by `tests::the_defaults_are_migration_0002s_ten_rows_verbatim`, which reads the
//! migration file itself and so needs no database.
//!
//! Every rung follows one rule, `connect.rs:299-302`'s: a key that is absent, `null`, non-numeric
//! or non-positive is **not a value** and falls through to the next rung. That is why
//! [`BudgetSource`] is recorded — "the compiled-in table answered" and "the row said so" are
//! different facts, and a surprising number is then traceable in one field rather than by
//! re-deriving the chain.

use core::time::Duration;
use std::collections::BTreeMap;

use serde::{Deserialize as _, Serialize};
use serde_json::Value;

use crate::model::{AgentId, COLLECT_CONFIRM_PATHS, IntegrateMode};
use crate::prompt::excerpt::ExcerptCaps;

/// ANA-5 §5.3's ten reserved `app_setting` keys, with the defaults migration `0002` seeds
/// (`0002_agent_probe.sql:68-79`).
///
/// The reserve is held in **basis points** rather than as an `f64` so the whole table is `Eq` and
/// the target is exact integer arithmetic on every box (see [`Budget::target`]).
pub const DEFAULTS: Defaults = Defaults {
    token_budget: 120_000,
    prompt_reserve_fraction_bp: 1_000,
    prompt_upstream_hops: 2,
    max_skill_tokens: 20_000,
    excerpt_max_files: 12,
    excerpt_file_line_cap: 400,
    excerpt_head_lines: 200,
    excerpt_max_file_bytes: 524_288,
    excerpt_max_scan_files: 20_000,
    excerpt_provider_deadline_ms: 1_500,
};

/// `project.settings.box_hostname`'s compiled default: the hostname is rendered (MOD-33 D267).
/// Not a field of [`Defaults`], which is the `app_setting` table: no App rung carries the key.
pub const BOX_HOSTNAME_DEFAULT: bool = true;

/// MOD-163 D19: `memory_capture`'s compiled default, on. An App **and** Project key, but not a
/// field of [`Defaults`] (`0002`'s ten rows): it is the first registry App key with no seeded
/// row, so its resolver falls through to this constant.
pub const MEMORY_CAPTURE_DEFAULT: bool = true;

/// MOD-141 M2 D5: `compete_fan_out`'s compiled default, off. An App key with no seeded row, like
/// `memory_capture`; only the graph editor reads it (`R-LATER-13`).
pub const COMPETE_FAN_OUT_DEFAULT: bool = false;

/// MOD-164 D7: the longest model name a `light_model` value may carry, in characters.
pub const LIGHT_MODEL_MAX_CHARS: usize = 200;

/// MOD-122 M3 D6: `log_retention_days`'s compiled default, fourteen days. An App key with no
/// seeded row, like `memory_capture`; its reader is `htui`'s `worker_log::ship::retention_days`,
/// which falls back to the same fourteen for anything outside `1..=365`.
pub const LOG_RETENTION_DAYS_DEFAULT: u64 = 14;

/// MOD-166 M1 D9: `memory_suspect_retire_days`'s compiled default, fourteen days: how long a
/// suspect memory entry waits before the freshness sweep retires it. An App **and** Project key
/// with no seeded row, like `memory_capture`; [`resolve_memory_suspect_retire_days`] falls back to
/// it for anything outside `1..=365`.
pub const MEMORY_SUSPECT_RETIRE_DAYS_DEFAULT: u32 = 14;

/// `project.settings.allow_env_files`'s compiled default: a provider project whose session trees
/// hold env files is refused (MOD-89 D3, D4). Not a field of [`Defaults`]: no App rung.
pub const ALLOW_ENV_FILES_DEFAULT: bool = false;

/// §4.3's permitted upstream hop range; a stored value outside it is clamped and noted.
const HOPS_RANGE: (u8, u8) = (1, 2);
/// The largest reserve the resolver will honour: half the budget. A row claiming more would leave
/// the prompt less space than the response, which is a typo rather than a policy.
const MAX_RESERVE_BP: u32 = 5_000;

/// The compiled-in `app_setting` table of plan D101 (ANA-5 §5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Defaults {
    /// `token_budget`: the last rung of `docs/ANA-2.md:284`'s chain.
    pub token_budget: i64,
    /// `prompt_reserve_fraction`, ×10 000: `1_000` is the seeded `0.10`.
    pub prompt_reserve_fraction_bp: u32,
    /// `prompt_upstream_hops`, clamped to `1..=2`.
    pub prompt_upstream_hops: u8,
    /// `max_skill_tokens`: the aggregate skills cap that refuses rather than degrades.
    pub max_skill_tokens: i64,
    /// `excerpt_max_files`.
    pub excerpt_max_files: u32,
    /// `excerpt_file_line_cap`.
    pub excerpt_file_line_cap: u32,
    /// `excerpt_head_lines`.
    pub excerpt_head_lines: u32,
    /// `excerpt_max_file_bytes`.
    pub excerpt_max_file_bytes: u64,
    /// `excerpt_max_scan_files`.
    pub excerpt_max_scan_files: u32,
    /// `excerpt_provider_deadline_ms`.
    pub excerpt_provider_deadline_ms: u64,
}

impl Defaults {
    /// `0002`'s ten rows plus MOD-163's unseeded `memory_capture`, MOD-141's unseeded
    /// `compete_fan_out`, MOD-164's unseeded `light_model` (`null`, not configured) and MOD-122's
    /// unseeded `log_retention_days`, as `(key, value)` in **key byte order**, which is the order migration
    /// `0002`'s `INSERT` is compared against and the order a seeder must write them in.
    ///
    /// Iterated out of [`SettingKey::app_keys`] rather than spelled a second time (MOD-15 plan D7):
    /// the key list has one home, so a key added to the registry cannot be forgotten here and drift
    /// past `the_defaults_are_migration_0002s_ten_rows_verbatim`.
    #[must_use]
    pub fn as_rows(&self) -> Vec<(&'static str, Value)> {
        SettingKey::app_keys()
            .map(|key| (key.key(), self.value_of(key)))
            .collect()
    }

    /// One key's compiled-in value, as the JSON migration `0002` seeds.
    ///
    /// [`SettingKey::PromptReserveFraction`] is emitted through the same `f64` expression
    /// [`as_rows`](Self::as_rows) has always used, so the byte-for-byte `0002` pin is unaffected by
    /// the registry landing beside it.
    #[must_use]
    pub fn value_of(&self, key: SettingKey) -> Value {
        match key {
            SettingKey::AllowEnvFiles => Value::Bool(ALLOW_ENV_FILES_DEFAULT),
            SettingKey::BoxHostname => Value::Bool(BOX_HOSTNAME_DEFAULT),
            // MOD-44 M3 P44: no extra path, `collect_confirm_paths`'s absent reading.
            SettingKey::CollectConfirmPaths => Value::Array(Vec::new()),
            SettingKey::CompeteFanOut => Value::Bool(COMPETE_FAN_OUT_DEFAULT),
            // MOD-136 M1 S11: not configured; the coordinator has no agent part until one is picked.
            SettingKey::Coordinator => Value::Null,
            SettingKey::ExcerptFileLineCap => Value::from(self.excerpt_file_line_cap),
            SettingKey::ExcerptHeadLines => Value::from(self.excerpt_head_lines),
            SettingKey::ExcerptMaxFileBytes => Value::from(self.excerpt_max_file_bytes),
            SettingKey::ExcerptMaxFiles => Value::from(self.excerpt_max_files),
            SettingKey::ExcerptMaxScanFiles => Value::from(self.excerpt_max_scan_files),
            SettingKey::ExcerptProviderDeadlineMs => Value::from(self.excerpt_provider_deadline_ms),
            // MOD-133 M2 E7: no key is `local`, `IntegrateMode::project_default`'s reading.
            SettingKey::Integrate => Value::from(IntegrateMode::Local.as_str()),
            // MOD-164 D7: not configured; capture is skipped until someone picks one.
            SettingKey::LightModel => Value::Null,
            SettingKey::LogRetentionDays => Value::from(LOG_RETENTION_DAYS_DEFAULT),
            SettingKey::MaxSkillTokens => Value::from(self.max_skill_tokens),
            SettingKey::MemoryCapture => Value::Bool(MEMORY_CAPTURE_DEFAULT),
            SettingKey::MemorySuspectRetireDays => Value::from(MEMORY_SUSPECT_RETIRE_DAYS_DEFAULT),
            SettingKey::PromptReserveFraction => {
                Value::from(f64::from(self.prompt_reserve_fraction_bp) / 10_000.0)
            }
            SettingKey::UpstreamHops => Value::from(self.prompt_upstream_hops),
            SettingKey::TokenBudget => Value::from(self.token_budget),
        }
    }

    /// One key's compiled-in value in the unit [`SettingSpec::min`] and `max` are written in, which
    /// for [`SettingKind::Fraction`] is basis points.
    ///
    /// [`validate`]'s `not_above` rule needs a number for the peer key even when no rung stores
    /// one, and "no row" means the table below answers — so the rule compares against the same
    /// value the reader would have resolved rather than against nothing.
    fn integer(&self, key: SettingKey) -> i64 {
        match key {
            SettingKey::AllowEnvFiles => i64::from(ALLOW_ENV_FILES_DEFAULT),
            SettingKey::BoxHostname => i64::from(BOX_HOSTNAME_DEFAULT),
            SettingKey::CompeteFanOut => i64::from(COMPETE_FAN_OUT_DEFAULT),
            SettingKey::ExcerptFileLineCap => i64::from(self.excerpt_file_line_cap),
            SettingKey::ExcerptHeadLines => i64::from(self.excerpt_head_lines),
            SettingKey::ExcerptMaxFileBytes => {
                i64::try_from(self.excerpt_max_file_bytes).unwrap_or(i64::MAX)
            }
            SettingKey::ExcerptMaxFiles => i64::from(self.excerpt_max_files),
            SettingKey::ExcerptMaxScanFiles => i64::from(self.excerpt_max_scan_files),
            SettingKey::ExcerptProviderDeadlineMs => {
                i64::try_from(self.excerpt_provider_deadline_ms).unwrap_or(i64::MAX)
            }
            // No number at all; nothing is `not_above` them, so the zero is never compared.
            SettingKey::CollectConfirmPaths
            | SettingKey::Coordinator
            | SettingKey::Integrate
            | SettingKey::LightModel => 0,
            SettingKey::LogRetentionDays => LOG_RETENTION_DAYS_DEFAULT.cast_signed(),
            SettingKey::MaxSkillTokens => self.max_skill_tokens,
            SettingKey::MemoryCapture => i64::from(MEMORY_CAPTURE_DEFAULT),
            SettingKey::MemorySuspectRetireDays => i64::from(MEMORY_SUSPECT_RETIRE_DAYS_DEFAULT),
            SettingKey::PromptReserveFraction => i64::from(self.prompt_reserve_fraction_bp),
            SettingKey::UpstreamHops => i64::from(self.prompt_upstream_hops),
            SettingKey::TokenBudget => self.token_budget,
        }
    }
}

/// The twenty keys of the registry — ANA-5 §5.3's ten `app_setting` keys, two project-only
/// switches, MOD-33's `box_hostname` and MOD-89's `allow_env_files`, MOD-133's project-only
/// `integrate` (the project's default [`IntegrateMode`]), MOD-44's project-only
/// `collect_confirm_paths` (the paths a container run's collect asks about), MOD-163's
/// `memory_capture`, a switch both the App and the Project rung hold, MOD-141's
/// `compete_fan_out`, a switch only the App rung holds, MOD-164's `light_model`, an agent and
/// model only the App rung holds, MOD-122's `log_retention_days`, a number of days only the
/// App rung holds, MOD-166's `memory_suspect_retire_days`, a number of days both the App
/// and the Project rung hold, and MOD-136's `coordinator`, an agent and model only the Project
/// rung holds (a workspace's scope row is a project) — declared in **key byte order**: the
/// discriminant indexes [`SPECS`].
///
/// A typed key rather than a `&str`, because the writer this exists for is the one place a typo
/// used to be invisible: `positive_i64` treats an unknown key exactly as it treats a malformed
/// one, so a misspelled write would show one number in the editor and use another in the prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingKey {
    /// `allow_env_files`, MOD-89 D4's project-only switch: on, a provider project whose session
    /// trees hold env files warns instead of refusing.
    AllowEnvFiles = 0,
    /// `box_hostname`, a [`SettingKind::Boolean`] only a project holds (MOD-33 D267).
    BoxHostname = 1,
    /// `collect_confirm_paths`, MOD-44 M3 P44: the extra paths a collect of a run from a
    /// container target asks consent for, read by
    /// [`collect_confirm_paths`](crate::model::collect_confirm_paths); project only, the one
    /// [`SettingKind::PathList`].
    CollectConfirmPaths = 2,
    /// `compete_fan_out`, MOD-141 M2 D5: whether the step-graph editor offers the compete split;
    /// App only, off by default.
    CompeteFanOut = 3,
    /// `coordinator`, MOD-136 M1 S11: the agent and model a project's coordinator runs on, and on a
    /// workspace's scope row the workspace's; project only, the second [`SettingKind::AgentModel`].
    /// Unset gives the close-out checklist alone.
    Coordinator = 4,
    /// `excerpt_file_line_cap`.
    ExcerptFileLineCap = 5,
    /// `excerpt_head_lines`.
    ExcerptHeadLines = 6,
    /// `excerpt_max_file_bytes`.
    ExcerptMaxFileBytes = 7,
    /// `excerpt_max_files`.
    ExcerptMaxFiles = 8,
    /// `excerpt_max_scan_files`.
    ExcerptMaxScanFiles = 9,
    /// `excerpt_provider_deadline_ms`.
    ExcerptProviderDeadlineMs = 10,
    /// `integrate`, MOD-133 M2 E7: the project's default [`IntegrateMode`], read by
    /// [`IntegrateMode::project_default`]; project only, the one [`SettingKind::Integrate`].
    Integrate = 11,
    /// `light_model`, MOD-164 D7: the agent and model the run-end memory capture runs on; App
    /// only, the one [`SettingKind::AgentModel`].
    LightModel = 12,
    /// `log_retention_days`, MOD-122 M3 D6: the days stored worker logs and activity events are
    /// kept, on every box; App only.
    LogRetentionDays = 13,
    /// `max_skill_tokens`.
    MaxSkillTokens = 14,
    /// `memory_capture`, MOD-163 D19: automatic memory capture at run end; read by MOD-164.
    MemoryCapture = 15,
    /// `memory_suspect_retire_days`, MOD-166 M1 D9: the days a suspect memory entry waits before
    /// the freshness sweep retires it; App and Project, read by
    /// [`resolve_memory_suspect_retire_days`].
    MemorySuspectRetireDays = 16,
    /// `prompt_reserve_fraction`, the one [`SettingKind::Fraction`] of the App keys.
    PromptReserveFraction = 17,
    /// `prompt_upstream_hops` on the App rung, `upstream_hops` on a project (flag A).
    UpstreamHops = 18,
    /// `token_budget`, the only key all three rungs accept.
    TokenBudget = 19,
}

impl SettingKey {
    /// Every key, in key byte order. Not the `app_setting` list — that is [`Self::app_keys`].
    pub const ALL: [Self; 20] = [
        Self::AllowEnvFiles,
        Self::BoxHostname,
        Self::CollectConfirmPaths,
        Self::CompeteFanOut,
        Self::Coordinator,
        Self::ExcerptFileLineCap,
        Self::ExcerptHeadLines,
        Self::ExcerptMaxFileBytes,
        Self::ExcerptMaxFiles,
        Self::ExcerptMaxScanFiles,
        Self::ExcerptProviderDeadlineMs,
        Self::Integrate,
        Self::LightModel,
        Self::LogRetentionDays,
        Self::MaxSkillTokens,
        Self::MemoryCapture,
        Self::MemorySuspectRetireDays,
        Self::PromptReserveFraction,
        Self::UpstreamHops,
        Self::TokenBudget,
    ];

    /// The keys whose spec admits the `App` rung, in [`Self::ALL`] order: the ten `app_setting`
    /// keys migration `0002` seeds plus MOD-163's unseeded `memory_capture`, MOD-141's unseeded
    /// `compete_fan_out`, MOD-164's unseeded `light_model`, MOD-122's unseeded
    /// `log_retention_days` and MOD-166's unseeded `memory_suspect_retire_days`, and no
    /// project-only key (MOD-33 D276). [`Defaults::as_rows`] and the `app` group of `Settings > Prompt` iterate this, never
    /// `ALL`.
    pub fn app_keys() -> impl Iterator<Item = Self> {
        Self::ALL
            .into_iter()
            .filter(|key| key.spec().rungs.contains(Rungs::APP))
    }

    /// This key's row of the registry.
    #[must_use]
    pub const fn spec(self) -> &'static SettingSpec {
        &SPECS[self as usize]
    }

    /// The `app_setting.key` column value.
    #[must_use]
    pub const fn key(self) -> &'static str {
        self.spec().key
    }

    /// The reverse of [`Self::key`], `None` for a string outside the twenty.
    ///
    /// The two MOD-6 cache keys (`cache_refresh_seconds`, `cache_overlap_seconds`) are deliberately
    /// outside: their reader is `connect.rs`'s own `> 0` rule and the `0002` pin asserts exactly
    /// ten rows. Adding one is a variant, when MOD-12 or the connection section asks (plan D7).
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|candidate| candidate.key() == key)
    }
}

impl core::fmt::Display for SettingKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.key())
    }
}

/// Which rungs accept a key (plan D7): a three-flag bitset, and no `bitflags` dependency for three
/// bits that never grow — `docs/ANA-2.md:284`'s chain has exactly these three writable rungs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rungs(u8);

impl Rungs {
    /// An `app_setting` row.
    pub const APP: Self = Self(1);
    /// One key of `project.settings`.
    pub const PROJECT: Self = Self(2);
    /// `step_graph_phase.token_budget`.
    pub const PHASE: Self = Self(4);

    /// Whether every flag of `other` is set here.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// The union, spelled as a `const fn` so [`SPECS`] can build one.
    #[must_use]
    pub const fn or(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl core::ops::BitOr for Rungs {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        self.or(rhs)
    }
}

impl core::fmt::Display for Rungs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut written = false;
        for (flag, name) in [
            (Self::APP, "app"),
            (Self::PROJECT, "project"),
            (Self::PHASE, "phase"),
        ] {
            if self.contains(flag) {
                if written {
                    f.write_str("|")?;
                }
                f.write_str(name)?;
                written = true;
            }
        }
        if written { Ok(()) } else { f.write_str("no") }
    }
}

/// How a key's JSON is read (PRD D7's `kind`): ten keys are integers,
/// `prompt_reserve_fraction` is a float the reader rounds to basis points, the four switches,
/// `allow_env_files`, `box_hostname`, `compete_fan_out` and `memory_capture`, are booleans,
/// `light_model` is an agent and one of its models, `integrate` is an [`IntegrateMode`], and
/// `collect_confirm_paths` is a list of repo-relative paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    /// Read through `positive_i64` or a narrowing of it.
    Integer,
    /// Read through `as_f64` and rounded once, to basis points.
    Fraction,
    /// A JSON `true`/`false` (MOD-33 D267, MOD-89 D4). `min` 0 and `max` 1 are nominal: the reader takes the
    /// boolean and nothing else, so a number, a string or `null` is refused rather than coerced.
    Boolean,
    /// `null` or `{"agent_id": <uuid>, "model": <1..=200 chars>}` and no other field (MOD-164
    /// D7). `min` and `max` bound the model's length in characters; the agent is not checked
    /// against the registry, because ACP agents list no models until their first handshake.
    AgentModel,
    /// A JSON string naming an [`IntegrateMode`] (MOD-133 M2 E7). `"local"` and `"push"` are
    /// accepted; `"pull_request"` is refused until the forge adapter lands (MOD-134). `min` 0 and
    /// `max` 2 are nominal, the three modes. Clearing the key is `local`.
    Integrate,
    /// A JSON array of distinct repo-relative paths (MOD-44 M3 P44): `min` and `max` bound the
    /// number of entries, and each entry is 1..=[`PATH_LIST_ENTRY_MAX_BYTES`] bytes with no
    /// control character, not absolute and with no `..` component. A trailing `/` is kept: it
    /// names a directory. `null` is refused, since clearing the key is its own write; cleared, the
    /// list is empty.
    PathList,
}

/// The longest entry of a [`SettingKind::PathList`], in bytes (MOD-44 M3 P44).
pub const PATH_LIST_ENTRY_MAX_BYTES: usize = 4096;

/// One row of the registry (plan D7): the single source `DEFAULTS`, the migration pin, the
/// validator and milestone 5's editor all read.
///
/// `min` and `max` are **the reader's own clamps** in `unit`; for [`SettingKind::Fraction`] they
/// are basis points of the stored float. That is what makes "no value can be written that the read
/// half would clamp" checkable rather than aspirational — `ranges_are_the_readers_clamps` asserts
/// them against the resolver's constants, so a clamp that moves fails a unit test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingSpec {
    /// The `app_setting.key` column value. For a project-only key it is the registry's name and no
    /// `app_setting` row ever carries it.
    pub key: &'static str,
    /// The name under which `project.settings` holds it; `Some` exactly when `rungs` has
    /// [`Rungs::PROJECT`]. Two keys spell it differently there (flag A), and writing the App
    /// spelling into a project would store a key `resolve_hops` never looks at.
    pub project_key: Option<&'static str>,
    /// How the JSON is read.
    pub kind: SettingKind,
    /// The smallest value the reader honours, in `unit`.
    pub min: i64,
    /// The largest value the reader honours, in `unit`. Narrowed to `i32::MAX` on
    /// [`Rungs::PHASE`], whose column is `INTEGER` (flag C).
    pub max: i64,
    /// Which rungs accept the key.
    pub rungs: Rungs,
    /// The peer key this one may not exceed, the one cross-key rule the reader applies.
    pub not_above: Option<SettingKey>,
    /// What `min` and `max` count.
    pub unit: &'static str,
    /// One line for the editor milestone 5 builds.
    pub doc: &'static str,
}

/// `u32::MAX` as the `i64` the four `positive_u32` keys cap at.
const U32_MAX: i64 = u32::MAX as i64;

/// The registry, indexed by [`SettingKey`]'s discriminant.
pub const SPECS: [SettingSpec; 20] = [
    SettingSpec {
        key: "allow_env_files",
        project_key: Some("allow_env_files"),
        kind: SettingKind::Boolean,
        min: 0,
        max: 1,
        rungs: Rungs::PROJECT,
        not_above: None,
        unit: "on/off",
        doc: "A provider project whose session trees hold env files warns instead of refusing.",
    },
    SettingSpec {
        key: "box_hostname",
        project_key: Some("box_hostname"),
        kind: SettingKind::Boolean,
        min: 0,
        max: 1,
        rungs: Rungs::PROJECT,
        not_above: None,
        unit: "on/off",
        doc: "Whether a phase prompt's box section names this box; the digest never includes it.",
    },
    SettingSpec {
        key: COLLECT_CONFIRM_PATHS,
        project_key: Some(COLLECT_CONFIRM_PATHS),
        kind: SettingKind::PathList,
        min: 0,
        max: 64,
        rungs: Rungs::PROJECT,
        not_above: None,
        unit: "paths",
        doc: "Extra paths a collect of a run from a container target asks you to confirm before \
              they reach this box.",
    },
    SettingSpec {
        key: "compete_fan_out",
        project_key: None,
        kind: SettingKind::Boolean,
        min: 0,
        max: 1,
        rungs: Rungs::APP,
        not_above: None,
        unit: "on/off",
        doc: "Offer the compete split (several agents, one winner) in the step-graph editor.",
    },
    SettingSpec {
        key: "coordinator",
        project_key: Some("coordinator"),
        kind: SettingKind::AgentModel,
        min: 1,
        max: LIGHT_MODEL_MAX_CHARS as i64,
        rungs: Rungs::PROJECT,
        not_above: None,
        unit: "chars",
        doc: "The agent and model this project's coordinator runs on; unset gives the close-out \
              checklist alone.",
    },
    SettingSpec {
        key: "excerpt_file_line_cap",
        project_key: None,
        kind: SettingKind::Integer,
        min: 1,
        max: U32_MAX,
        rungs: Rungs::APP,
        not_above: None,
        unit: "lines",
        doc: "Lines of one file the excerpt scanner reads.",
    },
    SettingSpec {
        key: "excerpt_head_lines",
        project_key: None,
        kind: SettingKind::Integer,
        min: 1,
        max: U32_MAX,
        rungs: Rungs::APP,
        not_above: Some(SettingKey::ExcerptFileLineCap),
        unit: "lines",
        doc: "Lines quoted from the top of a file; the reader clamps it to excerpt_file_line_cap.",
    },
    SettingSpec {
        key: "excerpt_max_file_bytes",
        project_key: None,
        kind: SettingKind::Integer,
        min: 1,
        max: i64::MAX,
        rungs: Rungs::APP,
        not_above: None,
        unit: "bytes",
        doc: "Largest file the scanner opens; read as an i64, so i64::MAX is the ceiling (F2).",
    },
    SettingSpec {
        key: "excerpt_max_files",
        project_key: None,
        kind: SettingKind::Integer,
        min: 1,
        max: U32_MAX,
        rungs: Rungs::APP,
        not_above: None,
        unit: "files",
        doc: "Files quoted per prompt.",
    },
    SettingSpec {
        key: "excerpt_max_scan_files",
        project_key: None,
        kind: SettingKind::Integer,
        min: 1,
        max: U32_MAX,
        rungs: Rungs::APP,
        not_above: None,
        unit: "files",
        doc: "Files the scanner visits before it stops.",
    },
    SettingSpec {
        key: "excerpt_provider_deadline_ms",
        project_key: None,
        kind: SettingKind::Integer,
        min: 1,
        max: i64::MAX,
        rungs: Rungs::APP,
        not_above: None,
        unit: "ms",
        doc: "Wall clock the excerpt provider gets; read as an i64 (F2).",
    },
    SettingSpec {
        key: "integrate",
        project_key: Some(IntegrateMode::PROJECT_SETTING),
        kind: SettingKind::Integrate,
        min: 0,
        max: 2,
        rungs: Rungs::PROJECT,
        not_above: None,
        unit: "mode",
        doc: "How a finished run reaches the remote: local or push (pull_request comes with \
              MOD-134); a repo may override it.",
    },
    SettingSpec {
        key: "light_model",
        project_key: None,
        kind: SettingKind::AgentModel,
        min: 1,
        max: LIGHT_MODEL_MAX_CHARS as i64,
        rungs: Rungs::APP,
        not_above: None,
        unit: "chars",
        doc: "The agent and model the run-end memory capture runs on; unset skips the capture.",
    },
    SettingSpec {
        key: "log_retention_days",
        project_key: None,
        kind: SettingKind::Integer,
        min: 1,
        max: 365,
        rungs: Rungs::APP,
        not_above: None,
        unit: "days",
        doc: "Days stored logs and activity events are kept; all boxes.",
    },
    SettingSpec {
        key: "max_skill_tokens",
        project_key: None,
        kind: SettingKind::Integer,
        min: 1,
        max: i64::MAX,
        rungs: Rungs::APP,
        not_above: None,
        unit: "tokens",
        doc: "Tokens the skill section may take before the step is refused.",
    },
    SettingSpec {
        key: "memory_capture",
        project_key: Some("memory_capture"),
        kind: SettingKind::Boolean,
        min: 0,
        max: 1,
        rungs: Rungs::APP.or(Rungs::PROJECT),
        not_above: None,
        unit: "on/off",
        doc: "Automatic memory capture at run end (takes effect with automatic capture, MOD-164).",
    },
    SettingSpec {
        key: "memory_suspect_retire_days",
        project_key: Some("memory_suspect_retire_days"),
        kind: SettingKind::Integer,
        min: 1,
        max: 365,
        rungs: Rungs::APP.or(Rungs::PROJECT),
        not_above: None,
        unit: "days",
        doc: "Days a suspect memory entry waits before the freshness sweep retires it.",
    },
    SettingSpec {
        key: "prompt_reserve_fraction",
        project_key: None,
        kind: SettingKind::Fraction,
        min: 0,
        max: 5_000,
        rungs: Rungs::APP,
        not_above: None,
        unit: "bp",
        doc: "Share of the budget held back for the answer, 0.0 to 0.5.",
    },
    SettingSpec {
        key: "prompt_upstream_hops",
        project_key: Some("upstream_hops"),
        kind: SettingKind::Integer,
        min: 1,
        max: 2,
        rungs: Rungs::APP.or(Rungs::PROJECT),
        not_above: None,
        unit: "hops",
        doc: "Upstream items followed when quoting context.",
    },
    SettingSpec {
        key: "token_budget",
        project_key: Some("token_budget"),
        kind: SettingKind::Integer,
        min: 1,
        max: i64::MAX,
        rungs: Rungs::APP.or(Rungs::PROJECT).or(Rungs::PHASE),
        not_above: None,
        unit: "tokens",
        doc: "Prompt budget; the phase rung holds up to 2147483647.",
    },
];

/// [`validate`]'s first check on its own: `Some` is the sentence to refuse with, `None` is "this
/// rung accepts this key".
///
/// Separate because `clear_setting` and `setting` have the same rule and no value to validate
/// (plan D8), and a store that spelled the refusal itself would be a second sentence for a fact
/// this one already states — the drift the four text helpers in
/// [`store::traits`](crate::store::traits) exist to prevent.
#[must_use]
pub fn rung_refusal(key: SettingKey, at: Rungs) -> Option<String> {
    (!key.spec().rungs.contains(at)).then(|| format!("`{key}` is not accepted on the {at} rung"))
}

/// Refuses what the reader would clamp or ignore (plan D7, D8), in order: rung, kind, range,
/// `not_above`.
///
/// `at` is the single rung being written; `peer` is that same rung's current value of
/// `not_above`'s key, or `None` for "this rung stores none", in which case the compiled-in default
/// stands in — the number [`resolve_excerpt_caps`] would itself have resolved.
///
/// # The `not_above` rule is one-directional, by decision
///
/// It is checked when the **child** is written and never when the **peer** is, so "nothing this
/// accepts is a value the reader would clamp" is true of the value in front of it and of no other.
/// Concretely: `excerpt_head_lines` may not be set above `excerpt_file_line_cap`, but
/// `excerpt_file_line_cap` may be *lowered below* a stored `excerpt_head_lines` and that write is
/// accepted — after which [`resolve_excerpt_caps`]'s `.min(file_line_cap)` clamps the head the
/// caller never touched, and the store's own `excerpt_head_lines` no longer describes what the
/// reader uses.
///
/// Blueprint flag J, accepted by the maintainer rather than overlooked: the plan is authority and
/// this is recorded so the settings editor can show the consequence instead of implying the pair is
/// symmetric. A `not_below` twin would be one more field on [`SettingSpec`] if it is ever wanted.
///
/// The `String` is the whole sentence to show; the store wraps it in
/// [`StoreError::Constraint`](crate::store::StoreError::Constraint) unchanged, so the same words
/// reach the editor from `MemStore` and from `PgStore`.
///
/// # Errors
///
/// One of, in the order they are checked:
/// - `` `{key}` is not accepted on the {rung} rung ``
/// - `` `{key}` must be a JSON integer, got {value} `` / `` `{key}` must be a finite JSON number,
///   got {value} ``
/// - `` `{key}` = {n} is outside {min}..={max} {unit} `` — for a fraction, `` `{key}` = {value}
///   rounds to {n} bp, outside {min}..={max} bp ``
/// - `` `{key}` = {n} is above `{other}` = {m}; the reader would clamp it ``
/// - `` `{key}` must be a JSON boolean, got {value} `` — for a [`SettingKind::Boolean`], whose
///   only other check is the rung
/// - `` `{key}` must be null or {"agent_id": a UUID, "model": 1..=200 characters}, got {value} ``
///   — for a [`SettingKind::AgentModel`], whose only other check is the rung
/// - [`IntegrateMode::PullRequest`]'s [`selectable_refusal`](IntegrateMode::selectable_refusal)
///   sentence, or `` `integrate` is local, push or pull_request `` — for a
///   [`SettingKind::Integrate`], whose only other check is the rung
/// - for a [`SettingKind::PathList`], whose only other check is the rung, the first that applies
///   of `` `{key}` must be a JSON array of paths, got {value} ``, `` `{key}` holds {n} paths, more
///   than {max} `` and, for an entry, `` `{key}` holds {item}, which is not a path ``,
///   `` `{key}` holds a path of {n} bytes, outside 1..=4096 ``, `` `{key}` holds "{path}", which
///   has a control character ``, `` `{key}` holds "{path}", an absolute path; a path here is
///   relative to the repo ``, `` `{key}` holds "{path}", whose `..` leaves the repo `` and
///   `` `{key}` holds "{path}" twice ``
pub fn validate(
    key: SettingKey,
    at: Rungs,
    value: &Value,
    peer: Option<&Value>,
) -> Result<(), String> {
    let spec = key.spec();
    if let Some(refusal) = rung_refusal(key, at) {
        return Err(refusal);
    }

    // The phase rung is one `INTEGER` column, so it narrows the spec's own ceiling rather than
    // letting Postgres answer `22003` to a value validation had already accepted (flag C).
    let ceiling = if at == Rungs::PHASE {
        spec.max.min(i64::from(i32::MAX))
    } else {
        spec.max
    };

    let number = match spec.kind {
        SettingKind::Integer => {
            let Some(number) = value.as_i64() else {
                return Err(format!("`{key}` must be a JSON integer, got {value}"));
            };
            if number < spec.min || number > ceiling {
                return Err(format!(
                    "`{key}` = {number} is outside {}..={ceiling} {}",
                    spec.min, spec.unit
                ));
            }
            number
        }
        SettingKind::Fraction => {
            let Some(fraction) = value.as_f64().filter(|f| f.is_finite()) else {
                return Err(format!("`{key}` must be a finite JSON number, got {value}"));
            };
            // Saturating, as every float-to-integer cast has been since Rust 1.45: a fraction too
            // large to name lands on `i64::MAX` and is refused by the range rather than wrapping
            // into it.
            let number = (fraction * 10_000.0).round() as i64;
            if number < spec.min || number > ceiling {
                return Err(format!(
                    "`{key}` = {value} rounds to {number} bp, outside {}..={ceiling} bp",
                    spec.min
                ));
            }
            number
        }
        SettingKind::Boolean => {
            let Some(on) = value.as_bool() else {
                return Err(format!("`{key}` must be a JSON boolean, got {value}"));
            };
            i64::from(on)
        }
        // Shape only (MOD-164 D7): `null` is "not configured", and an agent that does not exist
        // is the capture's to skip, not the writer's to refuse.
        SettingKind::AgentModel => {
            if value.is_null() || light_model_of(value).is_some() {
                return Ok(());
            }
            return Err(format!(
                "`{key}` must be null or {{\"agent_id\": a UUID, \"model\": {}..={} characters}}, \
                 got {value}",
                spec.min, spec.max
            ));
        }
        // MOD-133 M2 E7: `local` and `push`; `pull_request` waits for the forge adapter. Whether
        // a repo has a remote is the form's check, not the writer's (M1 D3: runs refuse at start).
        SettingKind::Integrate => {
            let mode = value
                .as_str()
                .and_then(|text| text.parse::<IntegrateMode>().ok())
                .ok_or_else(|| format!("`{key}` is local, push or pull_request"))?;
            return match mode {
                IntegrateMode::PullRequest => Err(mode
                    .selectable_refusal(true)
                    .unwrap_or_else(|| format!("`{key}` cannot be {mode}"))),
                IntegrateMode::Local | IntegrateMode::Push => Ok(()),
            };
        }
        // MOD-44 M3 P44: shape only; `collect_confirm_paths` reads a superset of it.
        SettingKind::PathList => {
            return path_list_refusal(key, spec, value).map_or(Ok(()), Err);
        }
    };

    if let Some(other) = spec.not_above {
        let limit = peer
            .and_then(Value::as_i64)
            .unwrap_or_else(|| DEFAULTS.integer(other));
        if number > limit {
            return Err(format!(
                "`{key}` = {number} is above `{other}` = {limit}; the reader would clamp it"
            ));
        }
    }
    Ok(())
}

/// What [`validate`] refuses a [`SettingKind::PathList`] value with (MOD-44 M3 P44), `None` for a
/// list it accepts. Checked in order: a JSON array, at most `spec.max` entries, then each entry a
/// string of 1..=[`PATH_LIST_ENTRY_MAX_BYTES`] bytes with no control character, not absolute (a
/// leading `/` or `\`, or a drive `X:`), with no `..` component, and not one already listed. The
/// sentences are [`validate`]'s.
fn path_list_refusal(key: SettingKey, spec: &SettingSpec, value: &Value) -> Option<String> {
    let Some(items) = value.as_array() else {
        return Some(format!(
            "`{key}` must be a JSON array of paths, got {value}"
        ));
    };
    if i64::try_from(items.len()).unwrap_or(i64::MAX) > spec.max {
        return Some(format!(
            "`{key}` holds {} paths, more than {}",
            items.len(),
            spec.max
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    items.iter().find_map(|item| {
        let Some(path) = item.as_str() else {
            return Some(format!("`{key}` holds {item}, which is not a path"));
        };
        // `item` is the JSON string, so a control character is printed escaped.
        if !(1..=PATH_LIST_ENTRY_MAX_BYTES).contains(&path.len()) {
            Some(format!(
                "`{key}` holds a path of {} bytes, outside 1..={PATH_LIST_ENTRY_MAX_BYTES}",
                path.len()
            ))
        } else if path.chars().any(char::is_control) {
            Some(format!(
                "`{key}` holds {item}, which has a control character"
            ))
        } else if is_absolute_path(path) {
            Some(format!(
                "`{key}` holds {item}, an absolute path; a path here is relative to the repo"
            ))
        } else if path.split(['/', '\\']).any(|part| part == "..") {
            Some(format!("`{key}` holds {item}, whose `..` leaves the repo"))
        } else if !seen.insert(path) {
            Some(format!("`{key}` holds {item} twice"))
        } else {
            None
        }
    })
}

/// Whether `path` is absolute on any host a run's tree may come from: a leading `/` or `\`, or a
/// drive letter and `:`.
fn is_absolute_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    matches!(bytes.first(), Some(b'/' | b'\\'))
        || matches!(bytes, [drive, b':', ..] if drive.is_ascii_alphabetic())
}

/// Which rung of `docs/ANA-2.md:284`'s chain produced the budget, so a surprising number is
/// traceable in one field (§5.1).
///
/// The fourth rung is plan D101's: `app_setting` may lack a key on a database migrated before
/// `0002_agent_probe.sql`, and "the compiled-in table answered" is a different fact from "the row
/// said so".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetSource {
    /// `ResolvedPhase.token_budget`.
    Phase,
    /// `project.settings.token_budget`.
    Project,
    /// `app_setting.token_budget`.
    AppSetting,
    /// The compiled-in §5.3 default, because no rung above it carried a usable value.
    AppSettingDefault,
}

impl BudgetSource {
    /// The one spelling: the `budget_source` value `trim_record` serialises.
    ///
    /// See [`TrimStrategy::as_str`](crate::prompt::TrimStrategy::as_str) for why a view gets this
    /// rather than a table of its own.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Phase => "phase",
            Self::Project => "project",
            Self::AppSetting => "app_setting",
            Self::AppSettingDefault => "app_setting_default",
        }
    }
}

/// A resolved token budget: the number, its provenance, and the reserve held back for the response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// The resolved `token_budget`.
    pub tokens: i64,
    /// Which rung produced [`tokens`](Self::tokens).
    pub source: BudgetSource,
    /// `app_setting.prompt_reserve_fraction` in basis points: `1_000` is 0.10.
    ///
    /// Basis points rather than an `f64` so [`Budget`] is `Eq` and the target is exact integer
    /// arithmetic on every box. A budget that compared with float tolerance would make the trim,
    /// and therefore the prompt bytes, a function of rounding.
    pub reserve_bp: u32,
}

impl Budget {
    /// `floor(tokens × (1 − reserve))`, in integer arithmetic (§4.4 step 2).
    ///
    /// The reserve is the space the response and any tool schemas need. Continue's config-load
    /// warning is what happens without one: "This leaves only -24576 tokens for input context and
    /// will likely result in your inputs being truncated"
    /// (<https://github.com/continuedev/continue/issues/5166>).
    #[must_use]
    pub const fn target(&self) -> i64 {
        let reserve = self.reserve_bp as i64;
        let kept = if reserve >= 10_000 {
            0
        } else {
            10_000 - reserve
        };
        self.tokens.saturating_mul(kept) / 10_000
    }

    /// The reserve as the fraction `trim_record.reserve` records (§5.1).
    #[must_use]
    pub fn reserve(&self) -> f64 {
        f64::from(self.reserve_bp) / 10_000.0
    }
}

/// A rung's value when it is a usable positive integer, `None` when it is anything else.
///
/// One rule for every integer key, taken from the only generic-ish reader the tree already has
/// (`connect.rs:299-302`, which "skips any non-positive or non-numeric value"): absent, `null`,
/// a string, a bool, zero and negative all mean "this rung did not answer".
fn positive_i64(value: Option<&Value>) -> Option<i64> {
    value.and_then(Value::as_i64).filter(|n| *n > 0)
}

/// One key out of a `project.settings` object, which may be absent or may not be an object at all.
fn project_key<'a>(project: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    project?.get(key)
}

/// `docs/ANA-2.md:284`'s chain with plan D101's fourth rung: phase, project, `app_setting`, table.
///
/// The reserve is resolved independently of the budget and always from `app_setting`: ANA-5 §4.4
/// step 2 gives it no per-phase or per-project rung, and inventing one would make two boxes
/// disagree about how much of the same budget is spendable.
#[must_use]
pub fn resolve_budget(
    phase: Option<i32>,
    project: Option<&Value>,
    app: &BTreeMap<String, Value>,
) -> Budget {
    let reserve_bp = resolve_reserve_bp(app);
    let (tokens, source) = if let Some(tokens) = phase.filter(|n| *n > 0) {
        (i64::from(tokens), BudgetSource::Phase)
    } else if let Some(tokens) = positive_i64(project_key(project, "token_budget")) {
        (tokens, BudgetSource::Project)
    } else if let Some(tokens) = positive_i64(app.get("token_budget")) {
        (tokens, BudgetSource::AppSetting)
    } else {
        (DEFAULTS.token_budget, BudgetSource::AppSettingDefault)
    };
    Budget {
        tokens,
        source,
        reserve_bp,
    }
}

/// `app_setting.prompt_reserve_fraction` as basis points, clamped to `0..=5_000`.
///
/// The one fractional key of §5.3, and the reason §9's seed is SQL rather than an extension of
/// `SEEDED_SETTINGS`. Read as `f64` and rounded once, here, so no other code ever holds the float:
/// a budget compared with float tolerance would make the trim — and therefore the prompt bytes — a
/// function of rounding.
fn resolve_reserve_bp(app: &BTreeMap<String, Value>) -> u32 {
    let Some(fraction) = app
        .get("prompt_reserve_fraction")
        .and_then(Value::as_f64)
        .filter(|f| f.is_finite())
    else {
        return DEFAULTS.prompt_reserve_fraction_bp;
    };
    let bp = (fraction * 10_000.0).round();
    if bp <= 0.0 {
        0
    } else if bp >= f64::from(MAX_RESERVE_BP) {
        MAX_RESERVE_BP
    } else {
        // Exact: `bp` is a rounded float in `0 .. 5_000`, so the cast cannot lose a digit.
        bp as u32
    }
}

/// §4.3 step 2: `project.settings.upstream_hops`, then `app_setting.prompt_upstream_hops`, then 2.
///
/// A resolved value outside `1..=2` is **clamped and noted**, never an error: `R-PRM-1` permits one
/// or two hops, and a project that stored seven has a stale row rather than a broken step. The note
/// lands in `trim_record.notes`, which is where ANA-5 §5.1 puts conditions that are not errors.
#[must_use]
pub fn resolve_hops(
    project: Option<&Value>,
    app: &BTreeMap<String, Value>,
    notes: &mut Vec<String>,
) -> u8 {
    let raw = positive_i64(project_key(project, "upstream_hops"))
        .or_else(|| positive_i64(app.get("prompt_upstream_hops")))
        .unwrap_or_else(|| i64::from(DEFAULTS.prompt_upstream_hops));
    let (low, high) = HOPS_RANGE;
    let clamped = raw.clamp(i64::from(low), i64::from(high));
    if clamped != raw {
        notes.push(format!(
            "upstream hops clamped from {raw} to {clamped} (ANA-5 §4.3 allows {low}..={high})"
        ));
    }
    u8::try_from(clamped).unwrap_or(high)
}

/// §4.2's aggregate skills cap: `app_setting.max_skill_tokens`, then the table.
///
/// Resolved by the caller and carried on [`PromptSpec`](crate::prompt::PromptSpec) because
/// exceeding it **refuses the step** ([`AssembleError::SkillsExceedCap`](crate::prompt::AssembleError))
/// rather than dropping a binding — a silently dropped skill would break `R-ID-5`'s
/// identical-behaviour promise.
#[must_use]
pub fn resolve_max_skill_tokens(app: &BTreeMap<String, Value>) -> i64 {
    positive_i64(app.get("max_skill_tokens")).unwrap_or(DEFAULTS.max_skill_tokens)
}

/// `project.settings.box_hostname` (MOD-33 D267): whether the box section renders the hostname.
///
/// The house fall-through rule: absent, `null` or anything but a JSON boolean is not a value, and
/// [`BOX_HOSTNAME_DEFAULT`] answers. Project rung only — there is no `app_setting` row to fall to.
/// Resolved by the caller and carried on [`PromptSpec`](crate::prompt::PromptSpec), because
/// `assemble` is pure (ANA-5 invariant 2).
#[must_use]
pub fn resolve_box_hostname(project: Option<&Value>) -> bool {
    project_key(project, "box_hostname")
        .and_then(Value::as_bool)
        .unwrap_or(BOX_HOSTNAME_DEFAULT)
}

/// `memory_capture` (MOD-163 D19): the project's boolean, else the `app_setting` row's, else
/// [`MEMORY_CAPTURE_DEFAULT`]. The house fall-through rule: absent, `null` or a non-boolean is
/// not a value. Nothing reads it until MOD-164.
#[must_use]
pub fn resolve_memory_capture(project: Option<&Value>, app: &BTreeMap<String, Value>) -> bool {
    project_key(project, "memory_capture")
        .and_then(Value::as_bool)
        .or_else(|| app.get("memory_capture").and_then(Value::as_bool))
        .unwrap_or(MEMORY_CAPTURE_DEFAULT)
}

/// `memory_suspect_retire_days` (MOD-166 M1 D9): the project's value, else the `app_setting`
/// row's, else [`MEMORY_SUSPECT_RETIRE_DAYS_DEFAULT`]. A value outside the spec's `1..=365`,
/// or anything but a JSON whole number, is not a value and the next rung answers, so the sweep
/// never waits a number of days the writer would have refused.
#[must_use]
pub fn resolve_memory_suspect_retire_days(
    project: Option<&Value>,
    app: &BTreeMap<String, Value>,
) -> u32 {
    let spec = SettingKey::MemorySuspectRetireDays.spec();
    let days = |value: Option<&Value>| {
        value
            .and_then(Value::as_i64)
            .filter(|n| (spec.min..=spec.max).contains(n))
            .and_then(|n| u32::try_from(n).ok())
    };
    days(project_key(project, spec.project_key.unwrap_or(spec.key)))
        .or_else(|| days(app.get(spec.key)))
        .unwrap_or(MEMORY_SUSPECT_RETIRE_DAYS_DEFAULT)
}

/// `compete_fan_out` (MOD-141 M2 D5): the `app_setting` row's boolean, else
/// [`COMPETE_FAN_OUT_DEFAULT`] (off). The house fall-through rule: absent, `null` or a
/// non-boolean is not a value. Only the graph editor reads it; the engine runs a compete node
/// whatever it says.
#[must_use]
pub fn resolve_compete_fan_out(app: &BTreeMap<String, Value>) -> bool {
    app.get("compete_fan_out")
        .and_then(Value::as_bool)
        .unwrap_or(COMPETE_FAN_OUT_DEFAULT)
}

/// The agent and model the run-end memory capture runs on (MOD-164 D7): the resolved
/// `light_model` App setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LightModel {
    /// `agent.id` of the agent to run the capture turn on.
    pub agent_id: AgentId,
    /// The model to ask that agent for, 1..=200 characters once trimmed, no NUL.
    pub model: String,
}

impl LightModel {
    /// The `light_model` value that resolves back to `self`, as the Settings row writes it.
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({ "agent_id": self.agent_id, "model": self.model })
    }
}

/// The JSON shape of a `light_model` value, and nothing more: two fields, no third.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct LightModelValue {
    agent_id: AgentId,
    model: String,
}

/// `value` as a [`LightModel`] when it has exactly the two fields, a UUID and a model of
/// 1..=[`LIGHT_MODEL_MAX_CHARS`] characters once trimmed (an all-space model has none) holding no
/// NUL (review L8); `None` for anything else, `null` included.
fn light_model_of(value: &Value) -> Option<LightModel> {
    let parsed = LightModelValue::deserialize(value).ok()?;
    let chars = parsed.model.trim().chars().count();
    ((1..=LIGHT_MODEL_MAX_CHARS).contains(&chars) && !parsed.model.contains('\0')).then_some(
        LightModel {
            agent_id: parsed.agent_id,
            model: parsed.model,
        },
    )
}

/// `light_model` (MOD-164 D7): the `app_setting` row's agent and model, or `None` when it is
/// unset, `null` or malformed — a hand-written row the writer never validated is "not
/// configured", never an error. App rung only; there is no compiled default.
#[must_use]
pub fn resolve_light_model(app: &BTreeMap<String, Value>) -> Option<LightModel> {
    app.get("light_model").and_then(light_model_of)
}

/// `coordinator` (MOD-136 M1 S11): the agent and model a project's coordinator runs on, read from
/// `project.settings`, or `None` when it is unset, `null` or malformed: "no agent part", never an
/// error, as for [`resolve_light_model`]. Project rung only, no compiled default. A workspace's
/// coordinator is the same key on the workspace's scope row, so the caller passes that row's blob.
#[must_use]
pub fn resolve_coordinator(project: Option<&Value>) -> Option<LightModel> {
    project_key(project, "coordinator").and_then(light_model_of)
}

/// `project.settings.allow_env_files` (MOD-89 D4): whether a provider project whose session trees
/// hold env files warns instead of refusing.
///
/// The house fall-through rule: absent, `null` or anything but a JSON boolean is not a value, and
/// [`ALLOW_ENV_FILES_DEFAULT`] (off) answers. Project rung only — there is no `app_setting` row to
/// fall to. No effect on a provider-less project, which only warns (D3).
#[must_use]
pub fn resolve_allow_env_files(project: Option<&Value>) -> bool {
    project_key(project, "allow_env_files")
        .and_then(Value::as_bool)
        .unwrap_or(ALLOW_ENV_FILES_DEFAULT)
}

/// §5.3's six `excerpt_*` keys: the four caps the audit records, the walk's scan cap, and the
/// provider deadline (blueprint B.8; T65 deferred this to T66 by name).
///
/// Three returns rather than one struct because the three go to three different places: the caps
/// are recorded verbatim in `trim_record.excerpts.caps`, the scan cap is the walk's and never
/// appears in the record, and the deadline belongs to the provider runner in `htui-agent`. Folding
/// them together would put two fields into the audit that ANA-5 `:1127` does not have.
///
/// Every key resolves independently under the one rung rule (`connect.rs:299-302`): absent, `null`,
/// non-numeric or non-positive falls through to [`DEFAULTS`]. `excerpt_head_lines` is then clamped
/// to `excerpt_file_line_cap` — a head above the cap that made a file window at all is a stored
/// typo, and honouring it would render more lines than the cap permits.
#[must_use]
pub fn resolve_excerpt_caps(app: &BTreeMap<String, Value>) -> (ExcerptCaps, u32, Duration) {
    let file_line_cap =
        positive_u32(app.get("excerpt_file_line_cap")).unwrap_or(DEFAULTS.excerpt_file_line_cap);
    let caps = ExcerptCaps {
        max_files: positive_u32(app.get("excerpt_max_files")).unwrap_or(DEFAULTS.excerpt_max_files),
        file_line_cap,
        head_lines: positive_u32(app.get("excerpt_head_lines"))
            .unwrap_or(DEFAULTS.excerpt_head_lines)
            .min(file_line_cap),
        max_file_bytes: positive_i64(app.get("excerpt_max_file_bytes"))
            .and_then(|bytes| u64::try_from(bytes).ok())
            .unwrap_or(DEFAULTS.excerpt_max_file_bytes),
    };
    let scan =
        positive_u32(app.get("excerpt_max_scan_files")).unwrap_or(DEFAULTS.excerpt_max_scan_files);
    let deadline = positive_i64(app.get("excerpt_provider_deadline_ms"))
        .and_then(|ms| u64::try_from(ms).ok())
        .unwrap_or(DEFAULTS.excerpt_provider_deadline_ms);
    (caps, scan, Duration::from_millis(deadline))
}

/// [`positive_i64`] narrowed, for the four `u32` caps. A row too large for a `u32` is a typo and
/// falls through rather than saturating into a cap nobody wrote.
fn positive_u32(value: Option<&Value>) -> Option<u32> {
    positive_i64(value).and_then(|n| u32::try_from(n).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Migration `0002_agent_probe.sql`, read at compile time so the assertion below needs no
    /// database. The Postgres-side twin is
    /// `htui-store/tests/migrations.rs::the_ten_ana5_defaults_land_with_their_values`.
    const MIGRATION_0002: &str =
        include_str!("../../../htui-store/migrations/0002_agent_probe.sql");

    /// The `('key', 'value'::jsonb)` pairs of `0002`'s `app_setting` INSERT, in file order.
    ///
    /// A five-line parser rather than a regex, because `htui-core` takes no regex dependency and
    /// the shape is fixed by the file this test exists to pin.
    fn migration_rows() -> Vec<(String, Value)> {
        let insert = MIGRATION_0002
            .split_once("INSERT INTO app_setting (key, value) VALUES")
            .expect("0002 seeds app_setting")
            .1;
        let insert = insert
            .split_once("ON CONFLICT")
            .expect("the INSERT is idempotent")
            .0;
        let mut rows = Vec::new();
        for line in insert.lines() {
            let Some(rest) = line.trim().strip_prefix('(') else {
                continue;
            };
            let (key, rest) = rest
                .trim_start_matches('\'')
                .split_once('\'')
                .expect("a quoted key");
            let value = rest
                .split_once('\'')
                .expect("a quoted value")
                .1
                .split_once('\'')
                .expect("a quoted value")
                .0;
            rows.push((
                key.to_owned(),
                serde_json::from_str(value).expect("a JSON literal"),
            ));
        }
        rows
    }

    #[test]
    fn the_defaults_are_migration_0002s_ten_rows_verbatim() {
        // D101: `app_setting` has no cache mirror and no generic reader, so the compiled-in table
        // is the only thing an offline box can fall back to. This is what stops the two drifting.
        let rows = migration_rows();
        assert_eq!(rows.len(), 10, "ANA-5 §5.3 reserves ten keys, got {rows:?}");
        let mut expected = rows.clone();
        expected.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        // MOD-163 D19, MOD-141 M2 D5, MOD-164 D7, MOD-122 M3 D6 and MOD-166 M1 D9:
        // `memory_capture`, `compete_fan_out`, `light_model`, `log_retention_days` and
        // `memory_suspect_retire_days` are App keys 0002 does not seed; their readers fall through
        // to the compiled defaults, so the seeded ten are the rows without them.
        let rows = DEFAULTS.as_rows();
        assert_eq!(
            rows.len(),
            15,
            "0002's ten rows plus the unseeded `memory_capture`, `compete_fan_out`, \
             `light_model`, `log_retention_days` and `memory_suspect_retire_days`"
        );
        assert!(rows.contains(&("memory_capture", Value::Bool(true))));
        assert!(rows.contains(&("compete_fan_out", Value::Bool(false))));
        assert!(rows.contains(&("light_model", Value::Null)));
        assert!(rows.contains(&("log_retention_days", json!(14))));
        assert!(rows.contains(&("memory_suspect_retire_days", json!(14))));
        assert_eq!(
            rows.into_iter()
                .filter(|(key, _)| !matches!(
                    *key,
                    "memory_capture"
                        | "compete_fan_out"
                        | "light_model"
                        | "log_retention_days"
                        | "memory_suspect_retire_days"
                ))
                .collect::<Vec<_>>(),
            expected
                .iter()
                .map(|(key, value)| (key.as_str(), value.clone()))
                .collect::<Vec<_>>(),
            "`DEFAULTS` and migration 0002 carry the same ten keys and the same ten values"
        );
    }

    #[test]
    fn as_rows_is_key_byte_order() {
        let keys: Vec<&str> = DEFAULTS.as_rows().into_iter().map(|(key, _)| key).collect();
        let mut sorted = keys.clone();
        sorted.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        assert_eq!(keys, sorted, "byte order, never a map's iteration order");
    }

    /// Every compiled-in default is a value its own spec accepts.
    ///
    /// The registry exists to refuse what the reader would ignore; a table whose own seeded value
    /// the validator rejects would make migration `0002` unwritable through the editor it feeds.
    #[test]
    fn every_default_validates_under_its_own_spec() {
        for key in SettingKey::ALL {
            let value = DEFAULTS.value_of(key);
            // The first rung the spec accepts: a project-only key has no App rung to validate on.
            let at = [Rungs::APP, Rungs::PROJECT, Rungs::PHASE]
                .into_iter()
                .find(|rung| key.spec().rungs.contains(*rung))
                .expect("every key accepts some rung");
            assert_eq!(
                validate(key, at, &value, None),
                Ok(()),
                "the compiled-in default of {key} is a value its own spec accepts on the {at} rung"
            );
        }
    }

    /// MOD-33 D267: the first boolean, and the first key only a project holds.
    #[test]
    fn box_hostname_is_a_project_only_boolean() {
        let spec = SettingKey::BoxHostname.spec();
        assert_eq!(
            *spec,
            SettingSpec {
                key: "box_hostname",
                project_key: Some("box_hostname"),
                kind: SettingKind::Boolean,
                min: 0,
                max: 1,
                rungs: Rungs::PROJECT,
                not_above: None,
                unit: "on/off",
                doc: spec.doc,
            }
        );
        assert!(!spec.doc.is_empty(), "the editor has a line to show");
        assert!(rung_refusal(SettingKey::BoxHostname, Rungs::APP).is_some());
        assert!(rung_refusal(SettingKey::BoxHostname, Rungs::PHASE).is_some());
        assert_eq!(rung_refusal(SettingKey::BoxHostname, Rungs::PROJECT), None);
        assert_eq!(
            SettingKey::ALL[1],
            SettingKey::BoxHostname,
            "`box_hostname` sorts second in key byte order, after `allow_env_files`"
        );
    }

    /// MOD-89 D4: the second boolean, and the second key only a project holds.
    #[test]
    fn allow_env_files_is_a_project_only_boolean() {
        let spec = SettingKey::AllowEnvFiles.spec();
        assert_eq!(
            *spec,
            SettingSpec {
                key: "allow_env_files",
                project_key: Some("allow_env_files"),
                kind: SettingKind::Boolean,
                min: 0,
                max: 1,
                rungs: Rungs::PROJECT,
                not_above: None,
                unit: "on/off",
                doc: spec.doc,
            }
        );
        assert!(!spec.doc.is_empty(), "the editor has a line to show");
        assert!(rung_refusal(SettingKey::AllowEnvFiles, Rungs::APP).is_some());
        assert!(rung_refusal(SettingKey::AllowEnvFiles, Rungs::PHASE).is_some());
        assert_eq!(
            rung_refusal(SettingKey::AllowEnvFiles, Rungs::PROJECT),
            None
        );
        assert_eq!(
            SettingKey::ALL[0],
            SettingKey::AllowEnvFiles,
            "`allow_env_files` sorts first in key byte order"
        );
    }

    /// D267, MOD-89 D4: a boolean is read as a boolean — a number, a string or `null` is refused,
    /// not coerced. Both switches share `validate`'s one kind-driven arm.
    #[test]
    fn validate_takes_a_boolean_and_nothing_else() {
        for key in [SettingKey::AllowEnvFiles, SettingKey::BoxHostname] {
            for on in [json!(true), json!(false)] {
                assert_eq!(
                    validate(key, Rungs::PROJECT, &on, None),
                    Ok(()),
                    "{on} is a value of the {key} switch"
                );
            }
            for value in [json!(1), json!("on"), Value::Null] {
                let refused = validate(key, Rungs::PROJECT, &value, None)
                    .expect_err("only a JSON boolean is a switch");
                assert!(
                    refused.starts_with(&format!("`{key}` must be a JSON boolean, got ")),
                    "the refusal of {value} names the key and the kind, got `{refused}`"
                );
            }
            assert_eq!(
                validate(key, Rungs::APP, &json!(true), None),
                Err(rung_refusal(key, Rungs::APP).expect("no App rung")),
                "the rung is checked before the kind for {key}"
            );
        }
    }

    /// The house fall-through rule: anything but a JSON boolean is not a value, and on answers.
    #[test]
    fn resolve_box_hostname_falls_through_to_on() {
        for project in [
            json!({}),
            json!({"box_hostname": null}),
            json!({"box_hostname": 1}),
            json!({"box_hostname": "off"}),
            json!("not an object"),
        ] {
            assert!(
                resolve_box_hostname(Some(&project)),
                "{project} carries no switch, so the default answers"
            );
        }
        assert!(resolve_box_hostname(None), "no project blob at all");
        assert!(!resolve_box_hostname(Some(&json!({"box_hostname": false}))));
        assert!(resolve_box_hostname(Some(&json!({"box_hostname": true}))));
    }

    /// MOD-89 D4: the same fall-through rule, to off — only a stored JSON `true` lets a provider
    /// project warn instead of refusing.
    #[test]
    fn resolve_allow_env_files_falls_through_to_off() {
        for project in [
            json!({}),
            json!({"allow_env_files": null}),
            json!({"allow_env_files": 1}),
            json!({"allow_env_files": "on"}),
            json!({"allow_env_files": "true"}),
            json!("not an object"),
            json!({"allow_env_files": false}),
        ] {
            assert!(
                !resolve_allow_env_files(Some(&project)),
                "{project} carries no `true`, so the refusal stands"
            );
        }
        assert!(!resolve_allow_env_files(None), "no project blob at all");
        assert!(resolve_allow_env_files(Some(
            &json!({"allow_env_files": true})
        )));
    }

    /// MOD-163 D19: the third switch, and the first one an App row may hold too (the
    /// `UpstreamHops` rung shape).
    #[test]
    fn memory_capture_is_an_app_and_project_boolean() {
        let spec = SettingKey::MemoryCapture.spec();
        assert_eq!(
            *spec,
            SettingSpec {
                key: "memory_capture",
                project_key: Some("memory_capture"),
                kind: SettingKind::Boolean,
                min: 0,
                max: 1,
                rungs: Rungs::APP.or(Rungs::PROJECT),
                not_above: None,
                unit: "on/off",
                doc: spec.doc,
            }
        );
        assert!(!spec.doc.is_empty(), "the editor has a line to show");
        assert_eq!(SettingKey::MemoryCapture.key(), "memory_capture");
        assert_eq!(rung_refusal(SettingKey::MemoryCapture, Rungs::APP), None);
        assert_eq!(
            rung_refusal(SettingKey::MemoryCapture, Rungs::PROJECT),
            None
        );
        assert!(rung_refusal(SettingKey::MemoryCapture, Rungs::PHASE).is_some());
        assert_eq!(
            SettingKey::ALL[15],
            SettingKey::MemoryCapture,
            "`memory_capture` sorts between `max_skill_tokens` and `prompt_reserve_fraction`"
        );
        for at in [Rungs::APP, Rungs::PROJECT] {
            assert_eq!(
                validate(SettingKey::MemoryCapture, at, &json!(true), None),
                Ok(())
            );
            assert!(
                validate(SettingKey::MemoryCapture, at, &json!(1), None).is_err(),
                "a number is refused, not coerced, on the {at} rung"
            );
        }
    }

    /// MOD-163 D19: default on; an App boolean answers when the project holds none; a project
    /// boolean beats the App row; a non-boolean on the project rung falls through.
    #[test]
    fn resolve_memory_capture_defaults_on_and_project_beats_app() {
        let off = app(&[("memory_capture", json!(false))]);
        assert!(resolve_memory_capture(None, &BTreeMap::new()), "default on");
        assert!(
            !resolve_memory_capture(None, &off),
            "the App row turns it off"
        );
        assert!(
            resolve_memory_capture(Some(&json!({"memory_capture": true})), &off),
            "the project beats the App row"
        );
        assert!(
            !resolve_memory_capture(Some(&json!({"memory_capture": "no"})), &off),
            "a non-boolean is not a value, so the App row answers"
        );
    }

    /// MOD-166 M1 D9: the days a suspect memory entry waits before the sweep retires it. An App
    /// and Project whole number of days in `1..=365`, default 14, under the same name on both
    /// rungs.
    #[test]
    fn memory_suspect_retire_days_is_an_app_and_project_integer() {
        let key = SettingKey::MemorySuspectRetireDays;
        let spec = key.spec();
        assert_eq!(
            *spec,
            SettingSpec {
                key: "memory_suspect_retire_days",
                project_key: Some("memory_suspect_retire_days"),
                kind: SettingKind::Integer,
                min: 1,
                max: 365,
                rungs: Rungs::APP.or(Rungs::PROJECT),
                not_above: None,
                unit: "days",
                doc: spec.doc,
            }
        );
        assert!(!spec.doc.is_empty(), "the editor has a line to show");
        assert_eq!(
            SettingKey::ALL[16],
            key,
            "`memory_suspect_retire_days` sorts between `memory_capture` and \
             `prompt_reserve_fraction`"
        );
        assert_eq!(
            SettingKey::from_key("memory_suspect_retire_days"),
            Some(key)
        );
        assert_eq!(MEMORY_SUSPECT_RETIRE_DAYS_DEFAULT, 14);
        assert_eq!(DEFAULTS.value_of(key), json!(14), "a JSON number");
        assert_eq!(DEFAULTS.integer(key), 14);
        assert_eq!(rung_refusal(key, Rungs::APP), None);
        assert_eq!(rung_refusal(key, Rungs::PROJECT), None);
        assert!(rung_refusal(key, Rungs::PHASE).is_some());

        for at in [Rungs::APP, Rungs::PROJECT] {
            for days in [1, 14, 365] {
                assert_eq!(
                    validate(key, at, &json!(days), None),
                    Ok(()),
                    "{days} on {at}"
                );
            }
            assert_eq!(
                validate(key, at, &json!(0), None),
                Err("`memory_suspect_retire_days` = 0 is outside 1..=365 days".to_owned())
            );
            assert_eq!(
                validate(key, at, &json!(366), None),
                Err("`memory_suspect_retire_days` = 366 is outside 1..=365 days".to_owned())
            );
            assert!(
                validate(key, at, &json!("30"), None).is_err(),
                "a string is refused, never parsed, on the {at} rung"
            );
            assert!(
                validate(key, at, &json!(1.5), None).is_err(),
                "a fraction of a day is not a value on the {at} rung"
            );
        }
    }

    /// MOD-166 M1 D9: the project's value, else the App row's, else 14; a value outside
    /// `1..=365`, or not a whole number, is not a value and the next rung answers.
    #[test]
    fn resolve_memory_suspect_retire_days_project_then_app_then_default() {
        let name = "memory_suspect_retire_days";
        let none = BTreeMap::new();
        assert_eq!(
            resolve_memory_suspect_retire_days(None, &none),
            14,
            "default"
        );
        let thirty = app(&[(name, json!(30))]);
        assert_eq!(
            resolve_memory_suspect_retire_days(None, &thirty),
            30,
            "the App row answers when no project is given"
        );
        assert_eq!(
            resolve_memory_suspect_retire_days(Some(&json!({})), &thirty),
            30,
            "…or when the project holds no value"
        );
        assert_eq!(
            resolve_memory_suspect_retire_days(Some(&json!({ name: 7 })), &thirty),
            7,
            "the project beats the App row"
        );
        for edge in [1, 365] {
            assert_eq!(
                resolve_memory_suspect_retire_days(Some(&json!({ name: edge })), &thirty),
                edge,
                "{edge} is inside the range"
            );
            assert_eq!(
                resolve_memory_suspect_retire_days(None, &app(&[(name, json!(edge))])),
                edge
            );
        }
        for bad in [
            json!(0),
            json!(366),
            json!(-3),
            json!(1.5),
            json!("7"),
            json!(true),
            Value::Null,
        ] {
            assert_eq!(
                resolve_memory_suspect_retire_days(Some(&json!({ name: bad.clone() })), &thirty),
                30,
                "a project {bad} is ignored, so the App row answers"
            );
            assert_eq!(
                resolve_memory_suspect_retire_days(None, &app(&[(name, bad.clone())])),
                14,
                "an App {bad} is ignored, so the default answers"
            );
        }
        assert_eq!(
            resolve_memory_suspect_retire_days(Some(&json!([7])), &thirty),
            30,
            "a project settings value that is not an object holds no key"
        );
    }

    /// MOD-141 M2 D5: the fourth switch, and the first one only the App rung holds. Only the
    /// graph editor reads it.
    #[test]
    fn compete_fan_out_is_an_app_only_boolean() {
        let spec = SettingKey::CompeteFanOut.spec();
        assert_eq!(
            *spec,
            SettingSpec {
                key: "compete_fan_out",
                project_key: None,
                kind: SettingKind::Boolean,
                min: 0,
                max: 1,
                rungs: Rungs::APP,
                not_above: None,
                unit: "on/off",
                doc: spec.doc,
            }
        );
        assert!(!spec.doc.is_empty(), "the editor has a line to show");
        assert_eq!(SettingKey::CompeteFanOut.key(), "compete_fan_out");
        assert_eq!(rung_refusal(SettingKey::CompeteFanOut, Rungs::APP), None);
        assert!(rung_refusal(SettingKey::CompeteFanOut, Rungs::PROJECT).is_some());
        assert!(rung_refusal(SettingKey::CompeteFanOut, Rungs::PHASE).is_some());
        assert_eq!(
            SettingKey::ALL[3],
            SettingKey::CompeteFanOut,
            "`compete_fan_out` sorts between `collect_confirm_paths` and `excerpt_file_line_cap`"
        );
        for on in [json!(true), json!(false)] {
            assert_eq!(
                validate(SettingKey::CompeteFanOut, Rungs::APP, &on, None),
                Ok(()),
                "{on} is a value of the switch"
            );
        }
        assert!(
            validate(SettingKey::CompeteFanOut, Rungs::APP, &json!(1), None).is_err(),
            "a number is refused, not coerced"
        );
    }

    /// MOD-141 M2 D5: default off; only a stored JSON boolean is a value.
    #[test]
    fn resolve_compete_fan_out_defaults_off() {
        assert!(!resolve_compete_fan_out(&BTreeMap::new()), "default off");
        assert!(resolve_compete_fan_out(&app(&[(
            "compete_fan_out",
            json!(true)
        )])));
        assert!(!resolve_compete_fan_out(&app(&[(
            "compete_fan_out",
            json!(false)
        )])));
        for dud in [json!("on"), json!(1), Value::Null] {
            assert!(
                !resolve_compete_fan_out(&app(&[("compete_fan_out", dud.clone())])),
                "{dud} is not a boolean, so the default answers"
            );
        }
    }

    /// MOD-133 M2 E7: the project default `integrate`, a project-only string key that sorts
    /// between `excerpt_provider_deadline_ms` and `light_model`.
    #[test]
    fn integrate_is_a_project_only_mode() {
        let key = SettingKey::Integrate;
        let spec = key.spec();
        assert_eq!(spec.key, "integrate");
        assert_eq!(spec.project_key, Some(IntegrateMode::PROJECT_SETTING));
        assert_eq!(spec.kind, SettingKind::Integrate);
        assert_eq!(spec.rungs, Rungs::PROJECT);
        assert_eq!(spec.not_above, None);
        assert!(!spec.doc.is_empty(), "the editor has a line to show");
        assert!(rung_refusal(key, Rungs::APP).is_some());
        assert!(rung_refusal(key, Rungs::PHASE).is_some());
        assert_eq!(rung_refusal(key, Rungs::PROJECT), None);
        assert_eq!(key as usize, 11, "discriminant 11 in key byte order");
        assert_eq!(SettingKey::ALL[11], key);
        assert_eq!(SettingKey::from_key("integrate"), Some(key));
        assert_eq!(
            DEFAULTS.value_of(key),
            json!("local"),
            "clearing the key is `local`, `IntegrateMode::project_default`'s absent reading"
        );
        assert_eq!(
            IntegrateMode::project_default(&json!({})),
            Ok(IntegrateMode::Local),
            "…which no reader has to learn"
        );
    }

    /// MOD-133 M2 E7: `validate` takes `local` and `push`; `pull_request` waits for MOD-134 and
    /// is refused with the form's own sentence; anything else names the three modes.
    #[test]
    fn integrate_validates_local_and_push_only() {
        let key = SettingKey::Integrate;
        for ok in ["local", "push"] {
            assert_eq!(
                validate(key, Rungs::PROJECT, &json!(ok), None),
                Ok(()),
                "{ok} is a selectable mode"
            );
        }
        assert_eq!(
            validate(key, Rungs::PROJECT, &json!("pull_request"), None),
            Err(IntegrateMode::PullRequest
                .selectable_refusal(true)
                .expect("pull_request is refused")),
            "pull_request is refused until MOD-134"
        );
        let modes = "`integrate` is local, push or pull_request".to_owned();
        for dud in [
            json!("bogus"),
            json!("Push"),
            json!(""),
            json!(1),
            json!(true),
            Value::Null,
            json!({ "mode": "push" }),
        ] {
            assert_eq!(
                validate(key, Rungs::PROJECT, &dud, None),
                Err(modes.clone()),
                "{dud} is not a mode"
            );
        }
        assert_eq!(
            validate(key, Rungs::APP, &json!("push"), None),
            Err(rung_refusal(key, Rungs::APP).expect("no app rung")),
            "the rung is checked before the value"
        );
    }

    /// MOD-44 M3 P44: `collect_confirm_paths`, the one [`SettingKind::PathList`], project only,
    /// discriminant 2 in key byte order, and `[]` when cleared.
    #[test]
    fn collect_confirm_paths_is_a_project_only_path_list() {
        let key = SettingKey::CollectConfirmPaths;
        let spec = key.spec();
        assert_eq!(
            *spec,
            SettingSpec {
                key: "collect_confirm_paths",
                project_key: Some("collect_confirm_paths"),
                kind: SettingKind::PathList,
                min: 0,
                max: 64,
                rungs: Rungs::PROJECT,
                not_above: None,
                unit: "paths",
                doc: spec.doc,
            }
        );
        assert_eq!(
            spec.doc,
            "Extra paths a collect of a run from a container target asks you to confirm before \
             they reach this box."
        );
        assert_eq!(
            spec.project_key,
            Some(COLLECT_CONFIRM_PATHS),
            "the key the collect reads"
        );
        assert!(rung_refusal(key, Rungs::APP).is_some());
        assert!(rung_refusal(key, Rungs::PHASE).is_some());
        assert_eq!(rung_refusal(key, Rungs::PROJECT), None);
        assert_eq!(
            validate(key, Rungs::APP, &json!([".envrc"]), None),
            Err(rung_refusal(key, Rungs::APP).expect("no app rung")),
            "the App rung refuses it before the value"
        );
        assert!(
            !SettingKey::app_keys().any(|candidate| candidate == key),
            "never an `app_setting` row"
        );
        assert_eq!(key as usize, 2, "discriminant 2 in key byte order");
        assert_eq!(
            SettingKey::ALL[2],
            key,
            "`collect_confirm_paths` sorts between `box_hostname` and `compete_fan_out`"
        );
        assert_eq!(SettingKey::from_key("collect_confirm_paths"), Some(key));
        assert_eq!(
            DEFAULTS.value_of(key),
            json!([]),
            "cleared is no extra path"
        );
    }

    /// P44: a list of relative paths is accepted, a directory keeping its trailing `/`.
    #[test]
    fn collect_confirm_paths_accepts_relative_paths() {
        let key = SettingKey::CollectConfirmPaths;
        for ok in [
            json!([".envrc", "ops/"]),
            json!([]),
            json!(["tools/x.sh", "a\\b", "x..y", "...", "./bin"]),
            json!(["p".repeat(PATH_LIST_ENTRY_MAX_BYTES)]),
            Value::Array((0..64).map(|n| json!(format!("f{n}"))).collect()),
        ] {
            assert_eq!(
                validate(key, Rungs::PROJECT, &ok, None),
                Ok(()),
                "{ok} is a list of paths"
            );
        }
    }

    /// P44: every refusal is its own sentence, naming the key and the entry at fault.
    #[test]
    fn collect_confirm_paths_refuses_with_a_sentence_each() {
        let key = SettingKey::CollectConfirmPaths;
        let long = "p".repeat(PATH_LIST_ENTRY_MAX_BYTES + 1);
        let many = Value::Array((0..65).map(|n| json!(format!("f{n}"))).collect());
        for (value, sentence) in [
            (
                Value::Null,
                "`collect_confirm_paths` must be a JSON array of paths, got null".to_owned(),
            ),
            (
                json!(3),
                "`collect_confirm_paths` must be a JSON array of paths, got 3".to_owned(),
            ),
            (
                json!([".envrc", 4]),
                "`collect_confirm_paths` holds 4, which is not a path".to_owned(),
            ),
            (
                json!(["/etc/passwd"]),
                "`collect_confirm_paths` holds \"/etc/passwd\", an absolute path; a path here is \
                 relative to the repo"
                    .to_owned(),
            ),
            (
                json!(["\\x"]),
                "`collect_confirm_paths` holds \"\\\\x\", an absolute path; a path here is \
                 relative to the repo"
                    .to_owned(),
            ),
            (
                json!(["C:x"]),
                "`collect_confirm_paths` holds \"C:x\", an absolute path; a path here is \
                 relative to the repo"
                    .to_owned(),
            ),
            (
                json!(["../x"]),
                "`collect_confirm_paths` holds \"../x\", whose `..` leaves the repo".to_owned(),
            ),
            (
                json!(["a/..\\b"]),
                "`collect_confirm_paths` holds \"a/..\\\\b\", whose `..` leaves the repo"
                    .to_owned(),
            ),
            (
                json!(["ops/", ".envrc", "ops/"]),
                "`collect_confirm_paths` holds \"ops/\" twice".to_owned(),
            ),
            (
                json!([long]),
                "`collect_confirm_paths` holds a path of 4097 bytes, outside 1..=4096".to_owned(),
            ),
            (
                json!([""]),
                "`collect_confirm_paths` holds a path of 0 bytes, outside 1..=4096".to_owned(),
            ),
            (
                json!(["a\tb"]),
                "`collect_confirm_paths` holds \"a\\tb\", which has a control character".to_owned(),
            ),
            (
                many,
                "`collect_confirm_paths` holds 65 paths, more than 64".to_owned(),
            ),
        ] {
            assert_eq!(
                validate(key, Rungs::PROJECT, &value, None),
                Err(sentence),
                "{value}"
            );
        }
    }

    /// P44: the reader accepts a superset of the writer, so a value `validate` accepts reads back
    /// through `collect_confirm_paths` exactly as written, order kept.
    #[test]
    fn an_accepted_path_list_reads_back_unchanged() {
        let key = SettingKey::CollectConfirmPaths;
        for value in [
            json!([".envrc", "ops/"]),
            json!([]),
            json!(["tools/x.sh", "a\\b", "x..y", "./bin"]),
            Value::Array((0..64).map(|n| json!(format!("dir{n}/"))).collect()),
        ] {
            assert_eq!(validate(key, Rungs::PROJECT, &value, None), Ok(()));
            let written: Vec<String> = value
                .as_array()
                .expect("an array")
                .iter()
                .map(|item| item.as_str().expect("a string").to_owned())
                .collect();
            let mut settings = json!({});
            settings[COLLECT_CONFIRM_PATHS] = value;
            assert_eq!(
                crate::model::collect_confirm_paths(&settings),
                Ok(written),
                "{settings}"
            );
        }
    }

    /// A `light_model` value naming `agent` and `model`, the one shape the key takes.
    fn light(agent: &str, model: &str) -> Value {
        json!({ "agent_id": agent, "model": model })
    }

    /// A well-formed agent id for the `light_model` cases.
    const AGENT: &str = "0192f0c4-7b3a-7c1e-9a51-3c0d2f6e8a10";

    /// MOD-164 D7: the first [`SettingKind::AgentModel`], App only, unset by default. `null` (the
    /// compiled default) and `{agent_id, model}` are the two values it takes.
    #[test]
    fn light_model_accepts_null_and_an_agent_model_object() {
        let key = SettingKey::LightModel;
        let spec = key.spec();
        assert_eq!(
            *spec,
            SettingSpec {
                key: "light_model",
                project_key: None,
                kind: SettingKind::AgentModel,
                min: 1,
                max: LIGHT_MODEL_MAX_CHARS as i64,
                rungs: Rungs::APP,
                not_above: None,
                unit: "chars",
                doc: spec.doc,
            }
        );
        assert!(!spec.doc.is_empty(), "the editor has a line to show");
        assert_eq!(
            SettingKey::ALL[12],
            key,
            "`light_model` sorts between `integrate` and `log_retention_days`"
        );
        assert_eq!(DEFAULTS.value_of(key), Value::Null, "unset: not configured");
        assert_eq!(DEFAULTS.integer(key), 0);
        assert_eq!(rung_refusal(key, Rungs::APP), None);
        assert!(rung_refusal(key, Rungs::PROJECT).is_some());
        assert!(rung_refusal(key, Rungs::PHASE).is_some());

        assert_eq!(validate(key, Rungs::APP, &Value::Null, None), Ok(()));
        assert_eq!(
            validate(key, Rungs::APP, &light(AGENT, "opus"), None),
            Ok(())
        );
        // Characters, not bytes: two hundred two-byte characters are the ceiling.
        let widest = "\u{e9}".repeat(LIGHT_MODEL_MAX_CHARS);
        assert_eq!(
            validate(key, Rungs::APP, &light(AGENT, &widest), None),
            Ok(())
        );
        assert_eq!(
            validate(key, Rungs::PROJECT, &light(AGENT, "opus"), None),
            Err(rung_refusal(key, Rungs::PROJECT).expect("no project rung")),
            "the rung is checked before the shape"
        );
    }

    /// MOD-164 D7: `validate` checks the shape only — exactly two fields, a UUID and a model of
    /// 1..=200 characters once trimmed, holding no NUL (review L8). Agent membership is not checked
    /// (ACP agents list no models until their first handshake).
    #[test]
    fn light_model_refuses_extra_fields_a_bad_uuid_and_an_empty_model() {
        let key = SettingKey::LightModel;
        let too_wide = "m".repeat(LIGHT_MODEL_MAX_CHARS + 1);
        for (label, value) in [
            (
                "an extra field",
                json!({ "agent_id": AGENT, "model": "opus", "effort": "high" }),
            ),
            ("a bad uuid", light("not-a-uuid", "opus")),
            ("an empty model", light(AGENT, "")),
            ("an all-space model", light(AGENT, " \t ")),
            ("a model holding a NUL", light(AGENT, "op\0us")),
            ("a model of 201 characters", light(AGENT, &too_wide)),
            ("no model", json!({ "agent_id": AGENT })),
            ("no agent", json!({ "model": "opus" })),
            ("a numeric model", json!({ "agent_id": AGENT, "model": 7 })),
            ("a string", json!("opus")),
            ("a boolean", json!(true)),
            ("a number", json!(1)),
        ] {
            let refused = validate(key, Rungs::APP, &value, None)
                .expect_err("only null or {agent_id, model} is a light model");
            assert!(
                refused.starts_with("`light_model` must be null or "),
                "the refusal of {label} names the key and the shape, got `{refused}`"
            );
            assert!(
                refused.ends_with(&value.to_string()),
                "…and the value it refused ({label}), got `{refused}`"
            );
        }
    }

    /// MOD-136 M1 S11: `coordinator`, the second [`SettingKind::AgentModel`], is a project key
    /// only (a workspace's scope row is a project): the agent and model its coordinator runs on,
    /// unset by default. `null` and `{agent_id, model}` are the two values it takes.
    #[test]
    fn coordinator_is_a_project_only_agent_model_key() {
        let key = SettingKey::Coordinator;
        let spec = key.spec();
        assert_eq!(
            *spec,
            SettingSpec {
                key: "coordinator",
                project_key: Some("coordinator"),
                kind: SettingKind::AgentModel,
                min: 1,
                max: LIGHT_MODEL_MAX_CHARS as i64,
                rungs: Rungs::PROJECT,
                not_above: None,
                unit: "chars",
                doc: spec.doc,
            }
        );
        assert!(!spec.doc.is_empty(), "the editor has a line to show");
        assert_eq!(
            SettingKey::ALL[4],
            key,
            "`coordinator` sorts between `compete_fan_out` and `excerpt_file_line_cap`"
        );
        assert_eq!(SettingKey::from_key("coordinator"), Some(key));
        assert_eq!(DEFAULTS.value_of(key), Value::Null, "unset: no agent part");
        assert_eq!(DEFAULTS.integer(key), 0);
        assert!(
            SettingKey::app_keys().all(|app| app != key),
            "no App rung, so `app_keys` does not hold it"
        );
        assert_eq!(rung_refusal(key, Rungs::PROJECT), None);

        assert_eq!(validate(key, Rungs::PROJECT, &Value::Null, None), Ok(()));
        assert_eq!(
            validate(key, Rungs::PROJECT, &light(AGENT, "opus"), None),
            Ok(())
        );
        let widest = "\u{e9}".repeat(LIGHT_MODEL_MAX_CHARS);
        assert_eq!(
            validate(key, Rungs::PROJECT, &light(AGENT, &widest), None),
            Ok(()),
            "characters, not bytes"
        );
        for rung in [Rungs::APP, Rungs::PHASE] {
            assert_eq!(
                validate(key, rung, &light(AGENT, "opus"), None),
                Err(rung_refusal(key, rung).expect("a rung refusal")),
                "the {rung} rung is refused before the shape is looked at"
            );
            assert_eq!(
                validate(key, rung, &Value::Null, None),
                Err(rung_refusal(key, rung).expect("a rung refusal")),
                "…even for null"
            );
        }
    }

    /// MOD-136 M1 S11: the shape is `light_model`'s, named with the coordinator's own key.
    #[test]
    fn coordinator_refuses_other_shapes() {
        let key = SettingKey::Coordinator;
        let too_wide = "m".repeat(LIGHT_MODEL_MAX_CHARS + 1);
        for (label, value) in [
            (
                "an extra field",
                json!({ "agent_id": AGENT, "model": "opus", "effort": "high" }),
            ),
            ("a bad uuid", light("not-a-uuid", "opus")),
            ("an empty model", light(AGENT, "")),
            ("an all-space model", light(AGENT, " \t ")),
            ("a model holding a NUL", light(AGENT, "op\0us")),
            ("a model of 201 characters", light(AGENT, &too_wide)),
            ("no model", json!({ "agent_id": AGENT })),
            ("no agent", json!({ "model": "opus" })),
            ("a string", json!("opus")),
            ("a boolean", json!(true)),
            ("a number", json!(1)),
        ] {
            let refused = validate(key, Rungs::PROJECT, &value, None)
                .expect_err("only null or {agent_id, model} is a coordinator");
            assert!(
                refused.starts_with("`coordinator` must be null or "),
                "the refusal of {label} names the key and the shape, got `{refused}`"
            );
            assert!(
                refused.ends_with(&value.to_string()),
                "…and the value it refused ({label}), got `{refused}`"
            );
        }
    }

    /// MOD-136 M1 S11: the resolver answers `Some` only for a well-formed pair in the project's
    /// blob; unset, `null` and anything malformed are "no agent part", never an error.
    #[test]
    fn resolve_coordinator_is_none_when_unset_or_malformed() {
        assert_eq!(resolve_coordinator(None), None, "no project at all");
        assert_eq!(resolve_coordinator(Some(&json!({}))), None, "unset");
        assert_eq!(
            resolve_coordinator(Some(&json!({ "token_budget": 60_000 }))),
            None,
            "another key is not this one"
        );
        assert_eq!(
            resolve_coordinator(Some(&json!("not a blob"))),
            None,
            "a blob that is not an object"
        );
        for dud in [
            Value::Null,
            json!("opus"),
            light("not-a-uuid", "opus"),
            light(AGENT, ""),
            light(AGENT, "   "),
            light(AGENT, "haiku\0"),
            json!({ "agent_id": AGENT, "model": "opus", "extra": 1 }),
        ] {
            assert_eq!(
                resolve_coordinator(Some(&json!({ "coordinator": dud.clone() }))),
                None,
                "{dud} is not a coordinator"
            );
        }
        let haiku = LightModel {
            agent_id: AGENT.parse().expect("a uuid"),
            model: "haiku".to_owned(),
        };
        assert_eq!(
            resolve_coordinator(Some(&json!({ "coordinator": haiku.to_value() }))),
            Some(haiku.clone())
        );
        assert_eq!(
            validate(
                SettingKey::Coordinator,
                Rungs::PROJECT,
                &haiku.to_value(),
                None
            ),
            Ok(()),
            "what the row writes is what the writer accepts"
        );
    }

    /// MOD-164 D7: the resolver answers `Some` only for a well-formed value; unset, `null` and
    /// anything malformed are "not configured".
    #[test]
    fn resolve_light_model_is_none_when_unset_or_malformed() {
        assert_eq!(resolve_light_model(&BTreeMap::new()), None, "unset");
        for dud in [
            Value::Null,
            json!("opus"),
            light("not-a-uuid", "opus"),
            light(AGENT, ""),
            light(AGENT, "   "),
            light(AGENT, "haiku\0"),
            json!({ "agent_id": AGENT, "model": "opus", "extra": 1 }),
        ] {
            assert_eq!(
                resolve_light_model(&app(&[("light_model", dud.clone())])),
                None,
                "{dud} is not a light model"
            );
        }
        let haiku = LightModel {
            agent_id: AGENT.parse().expect("a uuid"),
            model: "haiku".to_owned(),
        };
        assert_eq!(
            resolve_light_model(&app(&[("light_model", light(AGENT, "haiku"))])),
            Some(haiku.clone())
        );
        assert_eq!(haiku.to_value(), light(AGENT, "haiku"), "the written shape");
        assert_eq!(
            validate(SettingKey::LightModel, Rungs::APP, &haiku.to_value(), None),
            Ok(()),
            "what the row writes is what the writer accepts"
        );
    }

    /// MOD-122 M3 D6: the retention of stored logs and activity events, App only, a whole number
    /// of days in `1..=365`, default 14 — the shipper's own key, range and default (`htui`'s
    /// `worker_log::ship`, pinned there by `log_retention_days_is_the_shippers_key`).
    #[test]
    fn log_retention_days_is_an_app_only_whole_number_of_days() {
        let key = SettingKey::LogRetentionDays;
        let spec = key.spec();
        assert_eq!(
            *spec,
            SettingSpec {
                key: "log_retention_days",
                project_key: None,
                kind: SettingKind::Integer,
                min: 1,
                max: 365,
                rungs: Rungs::APP,
                not_above: None,
                unit: "days",
                doc: spec.doc,
            }
        );
        assert!(
            spec.doc
                .contains("stored logs and activity events are kept; all boxes"),
            "the editor's help line: {}",
            spec.doc
        );
        assert_eq!(
            SettingKey::ALL[13],
            key,
            "`log_retention_days` sorts between `light_model` and `max_skill_tokens`"
        );
        assert_eq!(SettingKey::from_key("log_retention_days"), Some(key));
        assert_eq!(
            DEFAULTS.value_of(key),
            json!(LOG_RETENTION_DAYS_DEFAULT),
            "a JSON number, the shape the shipper's `as_u64` reads"
        );
        assert_eq!(LOG_RETENTION_DAYS_DEFAULT, 14);
        assert_eq!(DEFAULTS.integer(key), 14);
        assert_eq!(rung_refusal(key, Rungs::APP), None);
        assert!(rung_refusal(key, Rungs::PROJECT).is_some());
        assert!(rung_refusal(key, Rungs::PHASE).is_some());

        for days in [1, 30, 365] {
            assert_eq!(validate(key, Rungs::APP, &json!(days), None), Ok(()));
        }
        assert_eq!(
            validate(key, Rungs::APP, &json!(0), None),
            Err("`log_retention_days` = 0 is outside 1..=365 days".to_owned())
        );
        assert_eq!(
            validate(key, Rungs::APP, &json!(366), None),
            Err("`log_retention_days` = 366 is outside 1..=365 days".to_owned())
        );
        assert_eq!(
            validate(key, Rungs::APP, &json!("30"), None),
            Err("`log_retention_days` must be a JSON integer, got \"30\"".to_owned()),
            "a string is refused, never parsed: the shipper would ignore it"
        );
        assert!(
            validate(key, Rungs::APP, &json!(1.5), None).is_err(),
            "a fraction of a day is not a value"
        );
        assert_eq!(
            validate(key, Rungs::PROJECT, &json!(30), None),
            Err(rung_refusal(key, Rungs::PROJECT).expect("no project rung")),
            "the rung is checked before the range"
        );
    }

    /// D276: the App group and `as_rows` are the `app_setting` keys, never a project-only one:
    /// `0002`'s ten plus MOD-163's unseeded `memory_capture` (D19), MOD-141's unseeded
    /// `compete_fan_out` (M2 D5), MOD-164's unseeded `light_model` (D7), MOD-122's unseeded
    /// `log_retention_days` (M3 D6) and MOD-166's unseeded `memory_suspect_retire_days` (M1 D9).
    #[test]
    fn app_keys_are_0002s_ten_plus_memory_capture_in_byte_order() {
        let app: Vec<SettingKey> = SettingKey::app_keys().collect();
        assert_eq!(
            app.len(),
            15,
            "migration 0002 seeds ten rows, and `memory_capture`, `compete_fan_out`, \
             `light_model`, `log_retention_days` and `memory_suspect_retire_days`, unseeded"
        );
        assert_eq!(SettingKey::app_keys().count(), 15);
        assert!(app.contains(&SettingKey::MemoryCapture));
        assert!(app.contains(&SettingKey::CompeteFanOut));
        assert!(app.contains(&SettingKey::LightModel));
        assert!(app.contains(&SettingKey::LogRetentionDays));
        assert!(app.contains(&SettingKey::MemorySuspectRetireDays));
        assert!(!app.contains(&SettingKey::AllowEnvFiles));
        assert!(!app.contains(&SettingKey::BoxHostname));
        assert!(!app.contains(&SettingKey::Integrate));
        assert_eq!(
            app,
            SettingKey::ALL
                .into_iter()
                .filter(|key| !matches!(
                    key,
                    SettingKey::AllowEnvFiles
                        | SettingKey::BoxHostname
                        | SettingKey::CollectConfirmPaths
                        | SettingKey::Coordinator
                        | SettingKey::Integrate
                ))
                .collect::<Vec<_>>(),
            "`ALL` without the project-only keys, in the same order"
        );
        let keys: Vec<&str> = app.iter().map(|key| key.key()).collect();
        assert!(
            keys.windows(2)
                .all(|pair| pair[0].as_bytes() < pair[1].as_bytes()),
            "strictly ascending as bytes: {keys:?}"
        );
    }

    /// `min`/`max` are the reader's clamps, asserted against the reader's own constants rather
    /// than against copies of them, so a later edit to one fails here instead of drifting.
    #[test]
    fn ranges_are_the_readers_clamps() {
        let (low, high) = HOPS_RANGE;
        let hops = SettingKey::UpstreamHops.spec();
        assert_eq!(
            (hops.min, hops.max),
            (i64::from(low), i64::from(high)),
            "`resolve_hops` clamps to HOPS_RANGE, so the writer refuses outside it"
        );
        assert_eq!(
            SettingKey::PromptReserveFraction.spec().max,
            i64::from(MAX_RESERVE_BP),
            "`resolve_reserve_bp` clamps at MAX_RESERVE_BP basis points"
        );

        for key in [
            SettingKey::ExcerptFileLineCap,
            SettingKey::ExcerptHeadLines,
            SettingKey::ExcerptMaxFiles,
            SettingKey::ExcerptMaxScanFiles,
        ] {
            assert_eq!(
                key.spec().max,
                U32_MAX,
                "{key} is read through `positive_u32`, which drops anything wider"
            );
        }
        for key in [
            // F2: read as `positive_i64(..).and_then(|v| u64::try_from(v).ok())`, so the ceiling
            // is `i64::MAX` and not `u64::MAX` — above it the reader silently drops the row.
            SettingKey::ExcerptMaxFileBytes,
            SettingKey::ExcerptProviderDeadlineMs,
            SettingKey::MaxSkillTokens,
            SettingKey::TokenBudget,
        ] {
            assert_eq!(key.spec().max, i64::MAX, "{key} is read as an i64");
        }
        for key in SettingKey::ALL {
            assert!(
                key.spec().min >= 0,
                "{key} is read through a `positive_*` helper, so zero is not a value"
            );
        }
        assert_eq!(
            SettingKey::ExcerptHeadLines.spec().not_above,
            Some(SettingKey::ExcerptFileLineCap),
            "`resolve_excerpt_caps` clamps the head to the line cap, so the writer refuses above it"
        );
    }

    /// Flag A: the App key and the `project.settings` key are different strings for two of the
    /// ten, so a spec that accepted the project rung without naming its key would write something
    /// `resolve_hops` never reads.
    #[test]
    fn project_key_is_some_exactly_where_project_is_accepted() {
        for key in SettingKey::ALL {
            let spec = key.spec();
            assert_eq!(
                spec.project_key.is_some(),
                spec.rungs.contains(Rungs::PROJECT),
                "{key} declares a project key exactly when it accepts the project rung"
            );
        }
        assert_eq!(
            SettingKey::UpstreamHops.spec().project_key,
            Some("upstream_hops"),
            "`resolve_hops` reads `upstream_hops` out of the project, not the App spelling"
        );
        assert_eq!(
            SettingKey::UpstreamHops.key(),
            "prompt_upstream_hops",
            "…while the App row is the one migration 0002 seeds"
        );
    }

    /// The discriminant is the index and the keys ascend as bytes, which is what makes
    /// `SettingKey::app_keys` — `ALL` filtered, order kept — reproduce `as_rows`'s order without a
    /// second list.
    #[test]
    fn specs_are_indexed_by_discriminant() {
        for key in SettingKey::ALL {
            assert_eq!(
                SPECS[key as usize].key,
                key.key(),
                "{key} indexes its own spec"
            );
            assert_eq!(
                SettingKey::from_key(key.key()),
                Some(key),
                "{key} round-trips through its column value"
            );
        }
        let keys: Vec<&str> = SettingKey::ALL.into_iter().map(SettingKey::key).collect();
        let mut sorted = keys.clone();
        sorted.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        sorted.dedup();
        assert_eq!(keys.len(), 20, "twenty keys");
        assert_eq!(
            keys, sorted,
            "twenty distinct keys, strictly ascending as bytes"
        );
        assert!(
            SettingKey::from_key("cache_refresh_seconds").is_none(),
            "D7"
        );
    }

    /// The PRD's "stored equals effective": a value the writer accepts comes back out of the
    /// reader unchanged, rather than clamped into a number nobody wrote.
    #[test]
    fn an_accepted_value_survives_its_resolver() {
        for hops in 1_u8..=2 {
            let value = json!(hops);
            assert_eq!(
                validate(SettingKey::UpstreamHops, Rungs::APP, &value, None),
                Ok(())
            );
            let mut notes = Vec::new();
            assert_eq!(
                resolve_hops(None, &app(&[("prompt_upstream_hops", value)]), &mut notes),
                hops,
                "an accepted hop count is the hop count the walk uses"
            );
            assert!(notes.is_empty(), "…and nothing was clamped on the way");
        }

        let fraction = json!(0.25);
        assert_eq!(
            validate(
                SettingKey::PromptReserveFraction,
                Rungs::APP,
                &fraction,
                None
            ),
            Ok(())
        );
        assert_eq!(
            resolve_reserve_bp(&app(&[("prompt_reserve_fraction", fraction)])),
            2_500,
            "0.25 is 2500 basis points, held exactly"
        );

        let head = json!(DEFAULTS.excerpt_file_line_cap);
        let cap = DEFAULTS.value_of(SettingKey::ExcerptFileLineCap);
        assert_eq!(
            validate(SettingKey::ExcerptHeadLines, Rungs::APP, &head, Some(&cap)),
            Ok(()),
            "a head equal to the cap is accepted; `not_above` is not `not_equal`"
        );
        let (caps, _, _) = resolve_excerpt_caps(&app(&[
            ("excerpt_head_lines", head),
            ("excerpt_file_line_cap", cap),
        ]));
        assert_eq!(
            caps.head_lines, DEFAULTS.excerpt_file_line_cap,
            "…and it survives the clamp that refuses one line more"
        );
    }

    /// Flag C: `step_graph_phase.token_budget` is `INTEGER`, so the phase rung narrows the spec's
    /// own ceiling. Without this a write Postgres answers `22003` to would pass validation.
    #[test]
    fn phase_rung_caps_token_budget_at_i32() {
        let too_wide = json!(i64::from(i32::MAX) + 1);
        assert!(
            validate(SettingKey::TokenBudget, Rungs::PHASE, &too_wide, None).is_err(),
            "the phase column cannot hold it"
        );
        assert_eq!(
            validate(SettingKey::TokenBudget, Rungs::APP, &too_wide, None),
            Ok(()),
            "…while `app_setting.value` is JSONB and the reader is an i64"
        );
        assert_eq!(
            validate(
                SettingKey::TokenBudget,
                Rungs::PHASE,
                &json!(i32::MAX),
                None
            ),
            Ok(()),
            "the ceiling itself is accepted"
        );
    }

    /// The rung flag is checked before anything else, so a key on the wrong rung is refused by
    /// name rather than by range.
    #[test]
    fn a_key_is_refused_on_a_rung_that_does_not_accept_it() {
        let refused = validate(SettingKey::ExcerptMaxFiles, Rungs::PROJECT, &json!(3), None)
            .expect_err("`excerpt_max_files` has no project rung");
        assert!(
            refused.contains("excerpt_max_files") && refused.contains("project"),
            "the refusal names the key and the rung, got `{refused}`"
        );
        assert!(
            validate(SettingKey::UpstreamHops, Rungs::PHASE, &json!(1), None).is_err(),
            "`token_budget` is the phase rung's only key"
        );
    }

    /// Every refusal carries the key, the value and the rule, because `positive_i64` fails
    /// silently and a bare "invalid" would be indistinguishable from the silence it replaces.
    #[test]
    fn a_refusal_names_the_key_the_value_and_the_rule() {
        for (label, key, value) in [
            ("a string", SettingKey::TokenBudget, json!("120000")),
            ("a float", SettingKey::TokenBudget, json!(1.5)),
            ("null", SettingKey::TokenBudget, Value::Null),
            ("zero", SettingKey::TokenBudget, json!(0)),
            ("three hops", SettingKey::UpstreamHops, json!(3)),
            (
                "a string fraction",
                SettingKey::PromptReserveFraction,
                json!("0.1"),
            ),
            (
                "more than half",
                SettingKey::PromptReserveFraction,
                json!(0.5001),
            ),
            (
                "a negative fraction",
                SettingKey::PromptReserveFraction,
                json!(-0.1),
            ),
        ] {
            let refused = validate(key, Rungs::APP, &value, None)
                .expect_err("{label} is refused, never clamped");
            assert!(
                refused.contains(key.key()),
                "the refusal of {label} names `{key}`, got `{refused}`"
            );
        }

        let clamped = validate(
            SettingKey::ExcerptHeadLines,
            Rungs::APP,
            &json!(500),
            Some(&json!(400)),
        )
        .expect_err("a head above the cap would be clamped by the reader");
        assert!(
            clamped.contains("excerpt_file_line_cap"),
            "the `not_above` refusal names the peer it lost to, got `{clamped}`"
        );
        assert_eq!(
            validate(
                SettingKey::ExcerptHeadLines,
                Rungs::APP,
                &json!(500),
                Some(&json!(600))
            ),
            Ok(()),
            "…and accepts the same value once the peer allows it"
        );
        assert!(
            validate(
                SettingKey::ExcerptHeadLines,
                Rungs::APP,
                &json!(DEFAULTS.excerpt_file_line_cap + 1),
                None
            )
            .is_err(),
            "an absent peer is its compiled-in default, not `no rule`"
        );
    }

    fn app(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect()
    }

    #[test]
    fn chain_phase_project_app_default() {
        let app_rows = app(&[("token_budget", json!(90_000))]);
        let project = json!({ "token_budget": 60_000 });

        let phase = resolve_budget(Some(30_000), Some(&project), &app_rows);
        assert_eq!((phase.tokens, phase.source), (30_000, BudgetSource::Phase));

        let project_rung = resolve_budget(None, Some(&project), &app_rows);
        assert_eq!(
            (project_rung.tokens, project_rung.source),
            (60_000, BudgetSource::Project)
        );

        let app_rung = resolve_budget(None, None, &app_rows);
        assert_eq!(
            (app_rung.tokens, app_rung.source),
            (90_000, BudgetSource::AppSetting)
        );

        let floor = resolve_budget(None, None, &BTreeMap::new());
        assert_eq!(
            (floor.tokens, floor.source),
            (DEFAULTS.token_budget, BudgetSource::AppSettingDefault),
            "the compiled-in table answers, and says so"
        );
    }

    #[test]
    fn a_non_positive_rung_falls_through() {
        // The `connect.rs:299-302` rule: absent, null, non-numeric or non-positive is not a value.
        let app_rows = app(&[("token_budget", json!(90_000))]);
        for dud in [json!(0), json!(-1), json!("120000"), json!(null)] {
            let project = json!({ "token_budget": dud });
            let resolved = resolve_budget(None, Some(&project), &app_rows);
            assert_eq!(
                (resolved.tokens, resolved.source),
                (90_000, BudgetSource::AppSetting),
                "a project rung of {dud} is not a budget"
            );
        }
        for dud in [json!(0), json!(-5), json!(true)] {
            let resolved = resolve_budget(None, None, &app(&[("token_budget", dud.clone())]));
            assert_eq!(
                (resolved.tokens, resolved.source),
                (DEFAULTS.token_budget, BudgetSource::AppSettingDefault),
                "an app rung of {dud} is not a budget"
            );
        }
        assert_eq!(
            resolve_budget(Some(0), None, &app_rows).source,
            BudgetSource::AppSetting,
            "a phase budget of zero is not a budget either"
        );
    }

    #[test]
    fn reserve_is_basis_points() {
        assert_eq!(
            resolve_budget(None, None, &BTreeMap::new()).reserve_bp,
            DEFAULTS.prompt_reserve_fraction_bp
        );
        for (value, bp) in [
            (json!(0.10), 1_000),
            (json!(0.0), 0),
            (json!(0.125), 1_250),
            (json!(0.333_33), 3_333),
            (json!(0.9), 5_000),
            (json!(-0.5), 0),
        ] {
            assert_eq!(
                resolve_budget(
                    None,
                    None,
                    &app(&[("prompt_reserve_fraction", value.clone())])
                )
                .reserve_bp,
                bp,
                "{value} is {bp} basis points, clamped to 0..=5000"
            );
        }
        for dud in [json!("0.10"), json!(null)] {
            assert_eq!(
                resolve_budget(
                    None,
                    None,
                    &app(&[("prompt_reserve_fraction", dud.clone())])
                )
                .reserve_bp,
                DEFAULTS.prompt_reserve_fraction_bp,
                "{dud} is not a fraction"
            );
        }
    }

    #[test]
    fn hops_clamp_notes() {
        let mut notes = Vec::new();
        assert_eq!(resolve_hops(None, &BTreeMap::new(), &mut notes), 2);
        assert!(notes.is_empty(), "the default is not a clamp");

        let project = json!({ "upstream_hops": 1 });
        assert_eq!(
            resolve_hops(
                Some(&project),
                &app(&[("prompt_upstream_hops", json!(2))]),
                &mut notes
            ),
            1,
            "the project rung wins"
        );
        assert!(notes.is_empty());

        let dense = json!({ "upstream_hops": 7 });
        assert_eq!(resolve_hops(Some(&dense), &BTreeMap::new(), &mut notes), 2);
        assert_eq!(
            notes,
            vec!["upstream hops clamped from 7 to 2 (ANA-5 §4.3 allows 1..=2)".to_owned()],
            "§4.3 step 2: clamped and noted, never an error"
        );

        notes.clear();
        assert_eq!(
            resolve_hops(
                None,
                &app(&[("prompt_upstream_hops", json!(0))]),
                &mut notes
            ),
            2,
            "a non-positive rung falls through rather than clamping up"
        );
        assert!(notes.is_empty(), "falling through is not a clamp");
    }

    #[test]
    fn max_skill_tokens_falls_through_to_the_table() {
        assert_eq!(
            resolve_max_skill_tokens(&BTreeMap::new()),
            DEFAULTS.max_skill_tokens
        );
        assert_eq!(
            resolve_max_skill_tokens(&app(&[("max_skill_tokens", json!(500))])),
            500
        );
        assert_eq!(
            resolve_max_skill_tokens(&app(&[("max_skill_tokens", json!(-1))])),
            DEFAULTS.max_skill_tokens
        );
    }

    #[test]
    fn excerpt_caps_fall_through_key_by_key() {
        // §5.3's six `excerpt_*` keys, each independent: a project that configured two of them
        // must not lose the other four to the fall-through.
        let (caps, scan, deadline) = resolve_excerpt_caps(&BTreeMap::new());
        assert_eq!(
            caps,
            ExcerptCaps {
                max_files: DEFAULTS.excerpt_max_files,
                file_line_cap: DEFAULTS.excerpt_file_line_cap,
                head_lines: DEFAULTS.excerpt_head_lines,
                max_file_bytes: DEFAULTS.excerpt_max_file_bytes,
            }
        );
        assert_eq!(scan, DEFAULTS.excerpt_max_scan_files);
        assert_eq!(
            deadline,
            Duration::from_millis(DEFAULTS.excerpt_provider_deadline_ms)
        );

        let rows = app(&[
            ("excerpt_max_files", json!(3)),
            ("excerpt_head_lines", json!(40)),
            ("excerpt_max_scan_files", json!(500)),
            ("excerpt_provider_deadline_ms", json!(250)),
            // The `connect.rs:299-302` rule: neither of these is a value.
            ("excerpt_file_line_cap", json!(0)),
            ("excerpt_max_file_bytes", json!("524288")),
        ]);
        let (caps, scan, deadline) = resolve_excerpt_caps(&rows);
        assert_eq!(caps.max_files, 3);
        assert_eq!(caps.head_lines, 40);
        assert_eq!(caps.file_line_cap, DEFAULTS.excerpt_file_line_cap);
        assert_eq!(caps.max_file_bytes, DEFAULTS.excerpt_max_file_bytes);
        assert_eq!(scan, 500);
        assert_eq!(deadline, Duration::from_millis(250));
    }

    #[test]
    fn the_head_never_exceeds_the_line_cap() {
        // A head above the line cap is a stored typo, not a policy: `select` would then window a
        // file to more lines than the cap that made it window at all.
        let rows = app(&[
            ("excerpt_file_line_cap", json!(50)),
            ("excerpt_head_lines", json!(400)),
        ]);
        let (caps, _, _) = resolve_excerpt_caps(&rows);
        assert_eq!(caps.file_line_cap, 50);
        assert_eq!(caps.head_lines, 50, "clamped to the cap it sits under");
    }

    fn budget(tokens: i64, reserve_bp: u32) -> Budget {
        Budget {
            tokens,
            source: BudgetSource::AppSettingDefault,
            reserve_bp,
        }
    }

    #[test]
    fn the_target_is_integer_arithmetic_and_floors() {
        // §5.1's worked example: 120 000 at a 10% reserve is 108 000.
        assert_eq!(budget(120_000, 1_000).target(), 108_000);
        assert!((budget(120_000, 1_000).reserve() - 0.10).abs() < f64::EPSILON);
        // B.3's oversize fixture: 44 000 at 10% is 39 600.
        assert_eq!(budget(44_000, 1_000).target(), 39_600);
        // Floors rather than rounds: 1 001 × 0.9 is 900.9.
        assert_eq!(budget(1_001, 1_000).target(), 900);
        // The degenerate rungs still produce a number rather than a panic.
        assert_eq!(budget(120_000, 0).target(), 120_000);
        assert_eq!(budget(120_000, 10_000).target(), 0);
        assert_eq!(budget(0, 1_000).target(), 0);
    }

    #[test]
    fn the_source_serialises_as_the_record_spells_it() {
        for (source, text) in [
            (BudgetSource::Phase, "phase"),
            (BudgetSource::Project, "project"),
            (BudgetSource::AppSetting, "app_setting"),
            (BudgetSource::AppSettingDefault, "app_setting_default"),
        ] {
            assert_eq!(
                serde_json::to_value(source).expect("a string"),
                Value::String(text.to_owned())
            );
        }
    }
}
