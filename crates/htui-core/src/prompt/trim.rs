//! `R-PRM-3`'s fixed priority order, read as a **keep** order, and the record it writes
//! (ANA-5 §4.4 `:791-988`, §5.1 `:1483-1554`).
//!
//! `R-PRM-3` lists "template and skills first, then item body, then prior documents, then upstream
//! summaries, then excerpts". ANA-5 settles the reading that makes it coherent: the list is a
//! keep-priority, the head of it is **protected**, and trimming walks the tail backwards. The
//! literal reading — template and skills lose tokens first — would delete the phase instructions
//! before deleting a file excerpt, and would make `R-ID-5`'s "behaviour identical on every box"
//! false the moment a skill shrank under budget pressure.
//!
//! Three properties of this module are load-bearing beyond its own tests:
//!
//! * **Re-estimation after every rung** (§4.4 step 8). Every strategy is written as "change,
//!   re-wrap, re-estimate", never as arithmetic on the previous count, so the elision marker's own
//!   tokens and the wrapper's are always included. Codex had to patch exactly that class of bug:
//!   its truncation fix "accounts for 3-line marker overhead when calculating head/tail line
//!   budgets" (<https://github.com/openai/codex/pull/6476>).
//! * **One map, and only one.** [`SectionEntry`] — the `prompt` event payload's `sections[]` — is
//!   constructed by [`TrimRecord::section_entries`] and by nothing else (ANA-5 risk 12,
//!   `:1551-1554`). `trim_record` is canonical; the payload array is its abridged projection;
//!   nothing derives the other way, so the two cannot drift.
//! * **The floor and then the drop** (§4.4 step 7). A section that reached its floor without
//!   clearing the deficit still records the strategy it used and its elision counts; only the drop
//!   rewrites the row to `{ tokens_after: 0, strategy: dropped, trimmed: true }`. "This was
//!   dropped" is the fact a reader needs, so a dropped section keeps an entry.
//!
//! The two refusals live here too, and both happen **before** any session starts: a protected set
//! that alone exceeds the target, and skills over `max_skill_tokens`. Neither degrades anything —
//! §4.4 makes the first "the one budget condition that is an error rather than a trim", and §4.2
//! refuses rather than dropping a binding because a silently dropped skill breaks `R-ID-5`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::ids::{CommandId, EnvPresetId, McpServerId, MemoryEntryId};
use crate::model::link::UpstreamEntry;
use crate::model::memory::SnapshotMemoryEntry;
use crate::model::skill::{Activation, BindingLevel, SkillChoice};
use crate::prompt::estimate::TokenEstimator;
use crate::prompt::excerpt::{Excerpt, ExcerptAudit};
use crate::prompt::render::{self, PartState, Rendered, UpstreamState};
use crate::prompt::template::{Placeholder, TemplateRole};
use crate::prompt::{
    AssembleError, JudgeCandidate, MEMORY_SEPARATOR, PARTS_SEPARATOR, PromptSpec, SectionName,
    TemplateRef,
};
use crate::scrub::{Scrubber, Unmasked};

/// §4.4's floor for `item` and `judge_task`: half the body, and never fewer than this many lines.
const ITEM_FLOOR_LINES: usize = 80;
/// The same floor as a percentage of the body's own length.
const ITEM_FLOOR_PERCENT: usize = 50;
/// §4.4's floor for a surviving input document.
const DOCUMENT_FLOOR_LINES: usize = 40;
/// The same floor as a percentage.
const DOCUMENT_FLOOR_PERCENT: usize = 25;
/// §4.4's floor for `verify_failure`: the last 200 lines carry the failure.
const VERIFY_FLOOR_LINES: usize = 200;
/// §4.6c's floor for a handoff `step_summary`.
const STEP_SUMMARY_FLOOR_LINES: usize = 20;
/// `trim_record.v`: version 7 since MOD-127 M3 D10 added `command_choices` and `env_choices`; 6
/// since MOD-127 M2 D10 added `mcp_choices`; 5 since MOD-163 D17 added `memory`; 4 since MOD-33
/// D270 added `undigested`; 3 since MOD-9 D118 added `matched`, `no_match` and
/// `skill_choices[].path`; 2 since MOD-9 D42 added `skill_choices`; first, so a reader can branch
/// (§5.1).
const RECORD_VERSION: u8 = 7;

/// How a section lost content. Closed vocabulary (§5.1 `:1545`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrimStrategy {
    /// Nothing was taken. Every protected section carries this throughout.
    None,
    /// Head and tail kept, the middle elided with one marker.
    HeadTail,
    /// The tail kept, the head elided with one marker.
    TailCut,
    /// A diff degraded to its stat.
    StatOnly,
    /// §4.3's depth ladder: summaries degraded to one-liners, depth-2 rows dropped.
    StubLadder,
    /// The section, or the members of it counted in `dropped`, were removed entirely.
    Dropped,
}

impl TrimStrategy {
    /// The one spelling: the `strategy` value `trim_record` serialises, as a `&'static str`.
    ///
    /// The shape [`TemplateRole::as_str`](crate::prompt::TemplateRole::as_str) already has, and for
    /// the same reason: a view that renders this word must render *the row's* word, and a second
    /// table in a view is a second spelling waiting to drift. `the_two_spellings_agree` below is
    /// what holds the two in step.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::HeadTail => "head_tail",
            Self::TailCut => "tail_cut",
            Self::StatOnly => "stat_only",
            Self::StubLadder => "stub_ladder",
            Self::Dropped => "dropped",
        }
    }
}

/// A span rendered into the prompt text but excluded from `prompt_digest` (MOD-33 D263, D270).
///
/// Closed vocabulary, like [`TrimStrategy`]; the digest text carries the span's fixed stand-in
/// in its place, and the recorder hashes the digest text (D271).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum UndigestedSpan {
    /// The box section's `hostname:` value; the digest sees [`render::HOSTNAME_STAND_IN`].
    #[serde(rename = "box.hostname")]
    BoxHostname,
}

impl UndigestedSpan {
    /// The one spelling, as `trim_record.undigested[]` serialises it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BoxHostname => "box.hostname",
        }
    }
}

/// One memory entry that reached the prompt (MOD-163 D17): what `trim_record.memory.shown[]`
/// holds, in render order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MemoryShown {
    /// `memory_entry.id`.
    pub id: MemoryEntryId,
    /// The version the run froze.
    pub version: i32,
}

impl MemoryShown {
    /// The record row of one frozen entry.
    #[must_use]
    pub const fn of(entry: &SnapshotMemoryEntry) -> Self {
        Self {
            id: entry.id,
            version: entry.version,
        }
    }
}

/// `trim_record.memory` (MOD-163 D17).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryAudit {
    /// What reached the prompt after trimming, in render order; `[]` when the cap or the trim
    /// left nothing.
    pub shown: Vec<MemoryShown>,
    /// How many active entries the project had at run start.
    pub total: u32,
}

/// MOD-127 M2 D10: one MCP server a step resolved, and whether it launched. The record's `name`
/// is the server's, scrubbed with the rest of the record by [`TrimRecord::to_value`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpChoice {
    /// `mcp_server.id`.
    pub server: McpServerId,
    /// `mcp_server.name`.
    pub name: String,
    /// The winning attachment's level.
    pub level: BindingLevel,
    /// The winning attachment's activation.
    pub activation: Activation,
    /// Whether the winning attachment is not `off`: the pick the run froze.
    pub active: bool,
    /// What the launch did with it.
    pub outcome: McpOutcome,
}

/// MOD-127 M2 D10: what a step's launch did with one resolved server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpOutcome {
    /// The server is in the session's `mcp` list.
    Rendered,
    /// It is not, for the stated reason.
    Skipped(SkipReason),
}

/// MOD-127 M2 D10: why a resolved server was not launched. Carries names, never a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    /// The winning attachment is `off`.
    Off,
    /// The step's agent cannot use MCP servers of this transport at all.
    AgentUnsupported,
    /// The agent's transport has no way to carry this server's.
    TransportUnsupported,
    /// A `Secret` the server names is not among the project's secrets: the **name**.
    SecretMissing(String),
    /// The server's name is htui's own.
    ReservedName,
    /// MOD-127 M3 D10: a command the template does not place, because the body has no
    /// `{{commands}}` or its role (judge, handoff) never places one.
    NotPlaced,
}

impl SkipReason {
    /// The reason in the words the Prompt pane and the log use.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Off => "off".to_owned(),
            Self::AgentUnsupported => "agent_unsupported".to_owned(),
            Self::TransportUnsupported => "transport_unsupported".to_owned(),
            Self::SecretMissing(name) => format!("secret_missing {name}"),
            Self::ReservedName => "reserved_name".to_owned(),
            Self::NotPlaced => "not_placed".to_owned(),
        }
    }
}

/// MOD-127 M3 D10: one command a step resolved, and whether its prompt carried it. The record's
/// `name` is the command's, scrubbed with the prompt's inputs and again with the whole record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandChoice {
    /// `command.id`.
    pub command: CommandId,
    /// `command.name`.
    pub name: String,
    /// The winning attachment's level.
    pub level: BindingLevel,
    /// The winning attachment's activation: `always` or `off`.
    pub activation: Activation,
    /// Whether the winning attachment is not `off`: the pick the run froze.
    pub active: bool,
    /// What the assembly did with it.
    pub outcome: CommandOutcome,
}

/// MOD-127 M3 D10: what a step's prompt did with one resolved command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandOutcome {
    /// The command is in the prompt's `commands` section.
    Rendered,
    /// It is not: [`SkipReason::Off`] or [`SkipReason::NotPlaced`].
    Skipped(SkipReason),
}

/// MOD-127 M3 D10: one env preset a step resolved, whether its launch applied it, and the keys
/// it set. Names only: a key's value is in no row, a secret is named, never resolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvChoice {
    /// `env_preset.id`.
    pub preset: EnvPresetId,
    /// `env_preset.name`.
    pub name: String,
    /// The winning attachment's level.
    pub level: BindingLevel,
    /// The winning attachment's activation: `always` or `off`.
    pub activation: Activation,
    /// Whether the winning attachment is not `off`: the pick the run froze.
    pub active: bool,
    /// What the launch did with it.
    pub outcome: EnvOutcome,
    /// The keys it set, in its stored order; `[]` when it was skipped.
    pub keys: Vec<EnvKeyChoice>,
}

/// MOD-127 M3 D10: what a step's launch did with one resolved env preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvOutcome {
    /// Its keys are in the agent's environment, but for those a later preset replaced.
    Applied,
    /// It is not: [`SkipReason::Off`] or [`SkipReason::SecretMissing`].
    Skipped(SkipReason),
}

/// MOD-127 M3 D10: one key an applied env preset set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvKeyChoice {
    /// The variable's name.
    pub key: String,
    /// Where its value came from: a literal, or the **name** of a project secret.
    pub from: EnvSource,
    /// The name of the later preset that set the same key, whose value the agent got; `None` when
    /// this preset's value stands.
    pub replaced_by: Option<String>,
}

/// MOD-127 M3 D10: the source of one env key's value, by name only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvSource {
    /// A literal in the preset. The value is not recorded.
    Literal,
    /// A project secret: its **name**.
    Secret(String),
}

/// One row of `trim_record.sections` (§5.1 `:1505-1517`).
///
/// `tokens_before` and `tokens_after` are what the section costs **in this prompt**: a placeholder
/// placed twice by its body costs its section twice, which is why the rows sum to
/// `estimated_before` and `estimated_after` with no correction term.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Section {
    /// The closed name, rendered the one way [`SectionName::render`] renders it.
    pub name: SectionName,
    /// Estimated tokens at full size.
    pub tokens_before: i64,
    /// Estimated tokens as sent; `0` when the section was dropped.
    pub tokens_after: i64,
    /// Which strategy took the tokens.
    pub strategy: TrimStrategy,
    /// Whether the section lost content, including when it was dropped whole.
    pub trimmed: bool,
    /// The elision marker's first number, when there is a marker.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elided_lines: Option<u32>,
    /// The elision marker's second number, when there is a marker.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elided_bytes: Option<u64>,
    /// Upstream rows degraded to a one-liner by the ladder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stubbed: Option<u32>,
    /// Members removed: upstream rows, excerpt files, or documents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dropped: Option<u32>,
}

impl Section {
    /// A section that has not been touched yet.
    fn untouched(name: SectionName, tokens: i64) -> Self {
        Self {
            name,
            tokens_before: tokens,
            tokens_after: tokens,
            strategy: TrimStrategy::None,
            trimmed: false,
            elided_lines: None,
            elided_bytes: None,
            stubbed: None,
            dropped: None,
        }
    }
}

/// §5.2's abridged projection of one [`Section`].
///
/// Constructed by [`TrimRecord::section_entries`] and by nothing else; `prompt_digest.rs` greps the
/// tree to keep it that way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SectionEntry {
    /// The closed name.
    pub name: String,
    /// `tokens_after`, by the estimator named in the record.
    pub tokens: i64,
    /// Whether the section lost content.
    pub trimmed: bool,
}

/// `trim_record.template`: the row actually rendered (§5.1 `:1542`).
///
/// `role` is here because a digest alone cannot tell an auditor whether a phase template or one of
/// the two reserved names produced it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TemplateRecord {
    /// `prompt_template.name`.
    pub name: String,
    /// `prompt_template.version`, pinned, never `latest` (§4.7 rule 9).
    pub version: i32,
    /// Which closed placeholder set the body was parsed against.
    pub role: TemplateRole,
}

/// `run_step.trim_record`, version 7 (ANA-5 §5.1 as amended by MOD-9 D42/D118, MOD-33 D270,
/// MOD-163 D17 and MOD-127 M2 D10 and M3 D10).
///
/// Byte-stable, but **not** by the route §5.1 assumed. §5.1 says "`serde_json::Map` is a `BTreeMap`
/// in this workspace, so object keys serialise sorted"; that is false in a workspace build
/// (milestone-9 finding F-35). `agent-client-protocol` enables `serde_json/preserve_order` and
/// Cargo unifies features across the workspace, so this same `#[derive(Serialize)]` emits sorted
/// keys under `-p htui-core` and field declaration order under `--workspace`. Determinism is
/// unaffected — both orders are a pure function of the type — and nothing reads a key order:
/// `prompt_digest` is over the prompt text, and the column is `JSONB`, which reorders keys anyway.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TrimRecord {
    /// Schema version, first.
    pub v: u8,
    /// The pinned template row.
    pub template: TemplateRecord,
    /// The resolved budget.
    pub budget: i64,
    /// Which rung of the chain resolved it.
    pub budget_source: crate::prompt::settings::BudgetSource,
    /// The reserve as a fraction, the form §5.1 records.
    pub reserve: f64,
    /// `floor(budget × (1 − reserve))`.
    pub target: i64,
    /// The estimator id. Every token figure in this record is by this estimator and no other.
    pub estimator: &'static str,
    /// The sum of every section's `tokens_before`, plus the template's.
    pub estimated_before: i64,
    /// The sum of every section's `tokens_after`.
    pub estimated_after: i64,
    /// One row per section that had data, in render order, `template` first.
    pub sections: Vec<Section>,
    /// Every skill candidate and whether it rendered, in collapse order (MOD-9 D42, ANA-22 §6
    /// item 8). Always present; `[]` when the step had no candidate.
    pub skill_choices: Vec<SkillChoice>,
    /// MOD-127 M2 D10: every MCP server the step resolved and whether it launched, by server name
    /// bytes. Absent when the step bound none, so a server-less v 6 record differs from v 5 only
    /// in `v`. Names only: a secret's value is in no row (D3).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mcp_choices: Vec<McpChoice>,
    /// MOD-127 M3 D10: every command the step resolved and whether its prompt carried it, by
    /// command name bytes. Absent when the step bound none, so a command-less v 7 record differs
    /// from v 6 only in `v`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub command_choices: Vec<CommandChoice>,
    /// MOD-127 M3 D10: every env preset the step resolved and whether its launch applied it, in
    /// the order applied (level ascending, then name bytes). Absent when the step bound none.
    /// Names only: a key's value is in no row. Set at launch, not by the assembler.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub env_choices: Vec<EnvChoice>,
    /// Every span rendered into the prompt but excluded from `prompt_digest` (MOD-33 D270):
    /// `["box.hostname"]` when the box section named the hostname, else `[]`. Always present, and
    /// listed once however often the body places `{{box}}`. In v 4, a `box` entry in `sections`
    /// beside an empty list means the project's switch was off.
    pub undigested: Vec<UndigestedSpan>,
    /// MOD-163 D17: which memory entries reached the prompt after trimming, and how many the
    /// project had at run start. Absent when the spec carried none, so a memory-less v 5 record
    /// differs from v 4 only in `v`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory: Option<MemoryAudit>,
    /// §4.5's audit, verbatim.
    pub excerpts: ExcerptAudit,
    /// Conditions that are not errors: a clamped `hops`, a skipped repo, a declared stand-in.
    pub notes: Vec<String>,
}

impl TrimRecord {
    /// The record as JSON, for `run_step.trim_record` — **the only serialisation of a record, and
    /// the only one that may be persisted.** A convention, not a compiler guarantee: `TrimRecord`
    /// is `pub` and still derives `Serialize`, so `serde_json::to_value(&trim)` stays valid Rust
    /// and nothing in the build fails if it comes back. `a_trim_record_is_never_serialised_outside_to_value`
    /// (`tests/prompt_digest.rs`) is the grep that keeps it one convention.
    ///
    /// The `scrub` pass is whole-record and enumerates nothing: one call over the serialised
    /// [`Value`], reaching every string leaf **and every object key** (`scrub.rs:142-166`). That is
    /// what keeps the rule true when the next field is added — the defect this item fixes is a
    /// guarantee that was an enumeration, and an enumeration goes stale the day someone forgets
    /// to extend it. It is the same pass the assembler applies to the rendered bytes one layer up
    /// (`prompt/mod.rs:472-483`), and it is the same call the recorder makes on every payload
    /// (`record.rs`): scrub, then persist, or refuse and persist nothing.
    ///
    /// **What this guarantees today, and what it does not.** `scrub` masks, then fails closed on
    /// residue. The residue half is live on every production path: the run engine hands in a
    /// `MinimalScrubber` with an **empty** secret list (`run_worker.rs:1253`), so what fires there
    /// is the prefix rules and the PEM marker, and a credential-shaped record string stops the
    /// write. The **masking** half is inert on that path — `mask` returns its input unchanged when
    /// the list is empty (`scrub.rs:119-121`) — so a record string that merely *equals* a resolved
    /// secret is still stored verbatim. That is a property of how the run engine builds its
    /// scrubber, not of this pass; the chat path, which does build one from resolved env
    /// (`agent_worker.rs:3059`), never reaches this method. Recorded rather than papered over:
    /// `R-SEC-3` requires the fail-closed half, and this delivers it.
    ///
    /// Masking is idempotent (`scrub.rs:52`, the `[REDACTED]` step-over at `:124-129`), so a
    /// caller that scrubs twice records the same bytes both times. That matters on the paths that
    /// do hold a populated list, where `excerpts.files[].repo`/`.path`, `skill_choices[].name`
    /// and `skill_choices[].path` arrive already masked by `scrubbed_inputs`.
    ///
    /// # Errors
    ///
    /// [`Unmasked`] when a string leaf still matches a credential rule after masking. `R-SEC-3`
    /// is fail-closed, so the caller must **not** persist the value at all.
    ///
    /// **What that costs the caller, stated plainly.** The refusal is raised before the record is
    /// written and before this step's own session starts, so nothing is persisted and this step
    /// spends no token. It is not, however, a *step* failure in the sense the word usually means.
    /// At the engine's three call sites the `?` reaches a different catch-all, and each writes
    /// `RunFailure::ScrubRefused`'s sentence where it already writes text (MOD-10 M1 D5):
    ///
    /// - `fail_hard` (a plain step): the run is `Failed`, with the sentence as `run.failure`, and
    ///   `cleanup_run` runs;
    /// - `fail_candidate` (a fan-out candidate): that candidate is `failed` with the sentence in
    ///   its item note, and the run goes on — a sibling may still win;
    /// - `fail_judge` (the judge): the judge's `gate_note` is `judge_session_failed: <sentence>`
    ///   and the run **parks**, with `run.failure` NULL.
    ///
    /// None of them blocks the item the way the assembler's own refusals do through
    /// `refuse_prompt`, so an item whose `template.name`, a caller note or a repo slug trips a
    /// pattern rule is left actionable and will be re-run into the same refusal.
    /// That is the shape plan D8 chose over moving the scrub into `assemble`, and the trade is
    /// recorded there rather than smoothed over here.
    ///
    /// The error names a rule and a JSON pointer and never the offending text — its `Display` and
    /// `Debug` are part of the security contract (`scrub.rs:61-78`). At this call site the
    /// rendered error reaches the run's failure reason and an item note, not a `session_event` row;
    /// the recorder's own `residue_row` is what writes the `error` event `scrub.rs:63-65`
    /// describes. The security point is the same either way: `path` is assembled from masked
    /// keys, so no text leaks.
    ///
    /// An **encode** failure is deliberately not an error here: it becomes `Value::Null`, which
    /// scrubs clean because it has no string leaf. See the note at the engine's call site for why
    /// that is unreachable for this type.
    pub fn to_value(&self, scrubber: &dyn Scrubber) -> Result<Value, Unmasked> {
        let mut value = serde_json::to_value(self).unwrap_or(Value::Null);
        scrubber.scrub(&mut value)?;
        Ok(value)
    }

    /// **The** `sections[]` map (ANA-5 `:1551-1554`): `{name, tokens_after, trimmed}`, same order.
    #[must_use]
    pub fn section_entries(&self) -> Vec<SectionEntry> {
        self.sections
            .iter()
            .map(|section| SectionEntry {
                name: section.name.render(),
                tokens: section.tokens_after,
                trimmed: section.trimmed,
            })
            .collect()
    }
}

/// MOD-163 D14: a section's span — its wrapper, plus the memory section's trailing
/// [`MEMORY_SEPARATOR`] or the `parts` section's trailing [`PARTS_SEPARATOR`] (MOD-139 M3 D5) —
/// estimated and multiplied by how often the body places it. The one arithmetic `Trimmer::new`,
/// `re_estimate` and `section_yardstick` record with (M-3), so each separator is counted, and
/// dropped, with its section and never with the frame.
fn span_tokens(est: TokenEstimator, rendered: &Rendered, weight: i64) -> i64 {
    let mut span = render::wrap(rendered);
    if rendered.name == SectionName::Memory {
        span.push_str(MEMORY_SEPARATOR);
    }
    if rendered.name == SectionName::Parts {
        span.push_str(PARTS_SEPARATOR);
    }
    est.estimate(&span) * weight
}

/// One entry in a role's trim order. A group (`Documents`, `Candidates`) is one entry because
/// §4.4 trims its members against one shared floor rather than one by one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrimStep {
    /// Rank 1: budget-derived rather than budget-trimmed, so it goes first.
    Excerpts,
    /// Phase rank 1b (MOD-163 D16): whole memory entries from the tail, then the section.
    Memory,
    /// Rank 2: §4.3's depth ladder.
    Upstream,
    /// Rank 2: full diff, then the stat, then the section.
    PreviousDiff,
    /// Rank 3: command output, tail-cut.
    VerifyFailure,
    /// Rank 3: the document group.
    Documents,
    /// Rank 3, after the documents (MOD-139 M3 D5): integrate's done parts, bodies head+tail
    /// last part first, then bodies dropped, then the section.
    Parts,
    /// Rank 4: head+tail, never dropped.
    Item,
    /// Judge rank 1: the per-candidate isolate cap.
    Candidates,
    /// Judge rank 2.
    JudgeTask,
    /// Handoff rank 1.
    DiffSoFar,
    /// Handoff rank 2.
    StepSummary,
}

/// The order sections lose tokens in, first to lose first (§4.4 `:830-851`).
///
/// The phase order is `R-PRM-3`'s list read backwards, with `verify_failure` placed before the
/// document group and the group before `item` (blueprint P-3, following §5.1's worked example
/// rather than §4.4's row text — the two disagree and the example is the one with arithmetic in
/// it). MOD-163 D16 puts project memory after the excerpts and before upstream (ANA-5 §4.4 as
/// amended 2026-10-20). MOD-139 M3 D5 puts integrate's `parts` in `R-PRM-3`'s "prior documents"
/// rank: after the document group, before `item`. The two role orders are §4.4's own two-entry
/// orders.
pub(crate) const fn trim_order(role: TemplateRole) -> &'static [TrimStep] {
    match role {
        TemplateRole::Phase => &[
            TrimStep::Excerpts,
            TrimStep::Memory,
            TrimStep::Upstream,
            TrimStep::PreviousDiff,
            TrimStep::VerifyFailure,
            TrimStep::Documents,
            TrimStep::Parts,
            TrimStep::Item,
        ],
        TemplateRole::Judge => &[TrimStep::Candidates, TrimStep::JudgeTask],
        TemplateRole::Handoff => &[
            TrimStep::DiffSoFar,
            TrimStep::StepSummary,
            TrimStep::Documents,
        ],
    }
}

/// What a section can be re-rendered from, and the state the ladder has put it in.
///
/// The trimmer re-renders rather than editing rendered bytes wherever the section has structure —
/// a fenced block, a set of blocks, an attribute that moves with the content — because editing the
/// bytes would mean parsing them back, and nothing in this crate parses a prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    /// Content is the body verbatim, so the trimmer edits it in place.
    PlainText,
    /// `spec.documents[i]`, content edited in place.
    Document(usize),
    /// One state per canonical upstream row.
    Upstream(Vec<UpstreamState>),
    /// The surviving excerpt indices, in the ranker's own order.
    Excerpts(Vec<usize>),
    /// The previous attempt's verification output, re-rendered when tail-cut.
    VerifyFailure,
    /// How many of `spec.memory.entries` are still rendered (a prefix; the tail goes first).
    Memory(usize),
    /// MOD-139 M3 D5: one ladder state per `spec.parts` block, positionally.
    Parts(Vec<PartState>),
    /// A diff; `true` once it has been degraded to its stat.
    Diff(bool),
    /// `candidates[i]`; `true` once its diff has been degraded to its stat.
    Candidate(usize, bool),
    /// Nothing to trim: a protected section, or one with no ladder.
    Fixed,
}

/// One section under the trimmer's control.
#[derive(Debug, Clone)]
struct Entry {
    /// Which slot substitutes this section.
    placeholder: Placeholder,
    /// The rendered content, as it currently stands.
    rendered: Rendered,
    /// How many times the body places [`Entry::placeholder`]: a section placed twice costs twice.
    weight: i64,
    /// What it can be re-rendered from.
    source: Source,
    /// The record row, kept up to date as the ladder runs.
    record: Section,
    /// `false` once the section has been dropped whole.
    alive: bool,
}

/// The canonical inputs the assembler resolved, which the trimmer re-renders from.
///
/// Separate from [`PromptSpec`] because both of these are **re-sorted** copies: the assembler does
/// not trust its caller's order (§4.7 rules 2 and 6), so trimming from `spec.upstream` directly
/// would re-render in the caller's order and change the bytes mid-trim.
pub(crate) struct Inputs<'a> {
    /// The spec, for the sections that carry no order of their own.
    pub(crate) spec: &'a PromptSpec,
    /// `spec.upstream` in `(depth, key bytes, item_id)` order.
    pub(crate) upstream: &'a [UpstreamEntry],
    /// The judge's candidates in the order this call renders them.
    pub(crate) candidates: &'a [JudgeCandidate],
}

/// What [`Trimmer::finish`] hands back to `assemble`.
pub(crate) struct Finished {
    /// The record's rows, in render order.
    pub(crate) sections: Vec<Section>,
    /// The surviving sections, in render order.
    pub(crate) live: Vec<(Placeholder, Rendered)>,
    /// The surviving excerpt indices.
    pub(crate) kept_excerpts: Vec<usize>,
    /// How many of `spec.memory.entries` reached the prompt: a prefix, `0` when none did.
    pub(crate) kept_memory: usize,
}

/// §4.4's numbered steps as one greedy linear pass.
///
/// Linear and not a priority search, deliberately: Priompt is the closest prior art and its own
/// authors disown the generality — "adding priorities to everything is sort of an anti-pattern" —
/// and its binary search over cutoffs is "not always guaranteed to produce the perfect
/// p_opt-cutoff". A linear pass over a five-entry order fixed by a requirement is exact,
/// explainable in one table, and auditable.
pub(crate) struct Trimmer<'a> {
    inputs: Inputs<'a>,
    est: TokenEstimator,
    target: i64,
    template_tokens: i64,
    entries: Vec<Entry>,
}

impl<'a> Trimmer<'a> {
    /// Takes the rendered sections in render order, already scrubbed, and estimates each one.
    pub(crate) fn new(
        inputs: Inputs<'a>,
        est: TokenEstimator,
        target: i64,
        template_tokens: i64,
        rendered: Vec<(Placeholder, Rendered, i64)>,
    ) -> Self {
        let entries = rendered
            .into_iter()
            .map(|(placeholder, rendered, weight)| {
                let tokens = span_tokens(est, &rendered, weight);
                let source = Self::source_of(&inputs, &rendered.name);
                Entry {
                    record: Section::untouched(rendered.name.clone(), tokens),
                    placeholder,
                    rendered,
                    weight,
                    source,
                    alive: true,
                }
            })
            .collect();
        Self {
            inputs,
            est,
            target,
            template_tokens,
            entries,
        }
    }

    /// Which ladder a section has, decided once at construction from its name.
    fn source_of(inputs: &Inputs<'a>, name: &SectionName) -> Source {
        match name {
            SectionName::Item | SectionName::JudgeTask | SectionName::StepSummary => {
                Source::PlainText
            }
            SectionName::Documents(kind) => inputs
                .spec
                .documents
                .iter()
                .position(|doc| &doc.kind == kind)
                .map_or(Source::Fixed, Source::Document),
            SectionName::Upstream => Source::Upstream(
                inputs
                    .upstream
                    .iter()
                    .map(UpstreamState::of)
                    .collect::<Vec<_>>(),
            ),
            SectionName::Excerpts => {
                Source::Excerpts((0..inputs.spec.excerpts.files.len()).collect())
            }
            SectionName::VerifyFailure => Source::VerifyFailure,
            SectionName::Memory => Source::Memory(
                inputs
                    .spec
                    .memory
                    .as_ref()
                    .map_or(0, |memory| memory.entries.len()),
            ),
            SectionName::Parts => Source::Parts(vec![PartState::Full; inputs.spec.parts.len()]),
            SectionName::PreviousDiff | SectionName::DiffSoFar => Source::Diff(false),
            SectionName::JudgeCandidate(index) => inputs
                .candidates
                .iter()
                .position(|c| c.fanout_index == *index)
                .map_or(Source::Fixed, |i| Source::Candidate(i, false)),
            SectionName::Template
            | SectionName::Persona
            | SectionName::Part
            | SectionName::Premerge
            | SectionName::Box
            | SectionName::Skills
            | SectionName::Commands
            | SectionName::CommandQueue
            | SectionName::FailureReason
            | SectionName::Output => Source::Fixed,
        }
    }

    /// What the whole prompt currently estimates at: the frame plus every live section.
    fn total(&self) -> i64 {
        self.template_tokens
            + self
                .entries
                .iter()
                .filter(|entry| entry.alive)
                .map(|entry| entry.record.tokens_after)
                .sum::<i64>()
    }

    /// How many tokens must still be reclaimed. `<= 0` means stop.
    fn deficit(&self) -> i64 {
        self.total() - self.target
    }

    /// The `skills` section's cost, which §4.2 caps on its own.
    fn skills_tokens(&self) -> i64 {
        self.entries
            .iter()
            .find(|entry| entry.record.name == SectionName::Skills)
            .map_or(0, |entry| entry.record.tokens_before)
    }

    /// The frame plus every section the trimmer may never touch.
    fn protected_tokens(&self) -> i64 {
        let role = self.inputs.spec.role;
        self.template_tokens
            + self
                .entries
                .iter()
                .filter(|entry| entry.record.name.is_protected(role))
                .map(|entry| entry.record.tokens_before)
                .sum::<i64>()
    }

    /// §4.4 step 4 and §4.2's cap, in the order D.1 fixes: skills first, because a step whose
    /// skills alone are over the cap is misconfigured in one place rather than two.
    ///
    /// # Errors
    ///
    /// [`AssembleError::SkillsExceedCap`] or [`AssembleError::BudgetTooSmall`]. Both happen before
    /// any session starts and before anything is digested, which is what criterion 10 asserts.
    pub(crate) fn refusals(&self) -> Result<(), AssembleError> {
        let skills = self.skills_tokens();
        let cap = self.inputs.spec.max_skill_tokens;
        if skills > cap {
            return Err(AssembleError::SkillsExceedCap {
                tokens: skills,
                cap,
            });
        }
        let needed = self.protected_tokens();
        if needed > self.target {
            return Err(AssembleError::BudgetTooSmall {
                needed,
                target: self.target,
            });
        }
        Ok(())
    }

    /// §4.4 steps 5 to 8: walk the order, stop the moment the deficit reaches zero.
    pub(crate) fn run(&mut self) {
        for step in trim_order(self.inputs.spec.role) {
            if self.deficit() <= 0 {
                return;
            }
            match step {
                TrimStep::Excerpts => self.trim_excerpts(),
                TrimStep::Memory => self.trim_memory(),
                TrimStep::Upstream => self.trim_upstream(),
                TrimStep::PreviousDiff => self.trim_diff(&SectionName::PreviousDiff),
                TrimStep::DiffSoFar => self.trim_diff(&SectionName::DiffSoFar),
                TrimStep::VerifyFailure => self.trim_verify_failure(),
                TrimStep::Documents => self.trim_documents(),
                TrimStep::Parts => self.trim_parts(),
                TrimStep::Item => {
                    self.head_tail_in_place(
                        &SectionName::Item,
                        ITEM_FLOOR_LINES,
                        ITEM_FLOOR_PERCENT,
                    );
                }
                TrimStep::JudgeTask => {
                    self.head_tail_in_place(
                        &SectionName::JudgeTask,
                        ITEM_FLOOR_LINES,
                        ITEM_FLOOR_PERCENT,
                    );
                }
                TrimStep::StepSummary => {
                    self.head_tail_in_place(&SectionName::StepSummary, STEP_SUMMARY_FLOOR_LINES, 0);
                }
                TrimStep::Candidates => self.trim_candidates(),
            }
        }
    }

    /// The record's rows, the surviving sections in render order, which excerpts survived, and how
    /// many memory entries (a prefix of `spec.memory.entries`) reached the prompt.
    pub(crate) fn finish(self) -> Finished {
        let kept = self
            .entries
            .iter()
            .find(|entry| entry.record.name == SectionName::Excerpts)
            // No entry means the section was never rendered — a body with no `{{excerpts}}` slot,
            // or no files to put in one — so **nothing** reached the model (§5.1 `:1536-1538`).
            // The earlier fallback was "every selected file survived", which recorded two files a
            // prompt carrying no `<file>` block never showed anybody (review finding M-1).
            .map_or_else(Vec::new, |entry| match (&entry.source, entry.alive) {
                (Source::Excerpts(kept), true) => kept.clone(),
                _ => Vec::new(),
            });
        // MOD-163 D17: no live memory section (none rendered, or the trim dropped it) is none shown.
        let kept_memory = self
            .entries
            .iter()
            .find(|entry| entry.record.name == SectionName::Memory)
            .map_or(0, |entry| match (&entry.source, entry.alive) {
                (Source::Memory(kept), true) => *kept,
                _ => 0,
            });
        let mut sections = Vec::with_capacity(self.entries.len());
        let mut live = Vec::with_capacity(self.entries.len());
        for entry in self.entries {
            sections.push(entry.record);
            if entry.alive {
                live.push((entry.placeholder, entry.rendered));
            }
        }
        Finished {
            sections,
            live,
            kept_excerpts: kept,
            kept_memory,
        }
    }

    /// The index of a section by name, if it was rendered and is still alive.
    fn live_index(&self, name: &SectionName) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.alive && &entry.record.name == name)
    }

    /// Re-measures one section after its content changed (§4.4 step 8).
    fn re_estimate(&mut self, index: usize) {
        let entry = &mut self.entries[index];
        entry.record.tokens_after = span_tokens(self.est, &entry.rendered, entry.weight);
    }

    /// §4.4 step 7's drop: the section leaves the prompt and keeps an entry saying so.
    fn drop_section(&mut self, index: usize) {
        let entry = &mut self.entries[index];
        entry.alive = false;
        entry.record.tokens_after = 0;
        entry.record.strategy = TrimStrategy::Dropped;
        entry.record.trimmed = true;
    }

    /// Records that a strategy took content from a section.
    fn mark(&mut self, index: usize, strategy: TrimStrategy) {
        let record = &mut self.entries[index].record;
        record.strategy = strategy;
        record.trimmed = true;
    }

    /// What one candidate *content* for the section at `index` would cost the whole prompt.
    ///
    /// The same arithmetic [`Trimmer::re_estimate`] records with — wrap the section, estimate it,
    /// multiply by the weight — handed to the window search so the two cannot disagree (M-3).
    fn section_yardstick(&self, index: usize) -> impl Fn(&str) -> i64 + use<> {
        let est = self.est;
        let weight = self.entries[index].weight;
        let shape = self.entries[index].rendered.clone();
        move |content: &str| {
            let candidate = Rendered {
                content: content.to_owned(),
                ..shape.clone()
            };
            span_tokens(est, &candidate, weight)
        }
    }

    // -- the per-section strategies ------------------------------------------------------------

    /// Drop whole files, highest rank number first; no file left means the section goes (§4.2).
    fn trim_excerpts(&mut self) {
        let Some(index) = self.live_index(&SectionName::Excerpts) else {
            return;
        };
        let mut removed = self.entries[index].record.dropped.unwrap_or(0);
        loop {
            let Source::Excerpts(kept) = &self.entries[index].source else {
                return;
            };
            if kept.is_empty() {
                break;
            }
            // Highest rank number is the worst file; `(repo, path)` breaks a tie, so two files the
            // ranker scored equally leave in one fixed order rather than in `Vec` order.
            let files = &self.inputs.spec.excerpts.files;
            let worst = kept
                .iter()
                .enumerate()
                .max_by(|(_, a), (_, b)| {
                    let (a, b) = (&files[**a], &files[**b]);
                    a.rank
                        .cmp(&b.rank)
                        .then_with(|| a.repo.as_bytes().cmp(b.repo.as_bytes()))
                        .then_with(|| a.path.as_bytes().cmp(b.path.as_bytes()))
                })
                .map(|(position, _)| position)
                .unwrap_or_default();
            let Source::Excerpts(kept) = &mut self.entries[index].source else {
                return;
            };
            kept.remove(worst);
            removed += 1;
            let surviving: Vec<Excerpt> = kept
                .iter()
                .map(|file| self.inputs.spec.excerpts.files[*file].clone())
                .collect();
            let Some(rendered) = render::excerpts(&surviving) else {
                break;
            };
            self.entries[index].rendered = rendered;
            self.entries[index].record.dropped = Some(removed);
            self.mark(index, TrimStrategy::Dropped);
            self.re_estimate(index);
            if self.deficit() <= 0 {
                return;
            }
        }
        if let Source::Excerpts(kept) = &mut self.entries[index].source {
            kept.clear();
        }
        self.entries[index].record.dropped = Some(
            removed.max(u32::try_from(self.inputs.spec.excerpts.files.len()).unwrap_or(u32::MAX)),
        );
        self.drop_section(index);
    }

    /// MOD-163 D16: whole entries off the **tail** (the oldest kept), re-rendering the left-out
    /// line after each; the last one takes the section and its separator with it.
    ///
    /// Renders from `self.inputs.spec.memory`, the **masked** spec, so a re-render cannot bring an
    /// unmasked byte back (review C-1); every rung is a prefix of the scanned full section plus
    /// the fixed left-out line (`left_out_line`: fixed text and two counts, no entry bytes). The
    /// counters go in before the render, as in
    /// [`Trimmer::trim_upstream`] (L-1).
    fn trim_memory(&mut self) {
        let Some(index) = self.live_index(&SectionName::Memory) else {
            return;
        };
        let Some(memory) = self.inputs.spec.memory.as_ref() else {
            return;
        };
        let mut removed = self.entries[index].record.dropped.unwrap_or(0);
        loop {
            let Source::Memory(kept) = &mut self.entries[index].source else {
                return;
            };
            if *kept == 0 {
                break;
            }
            *kept -= 1;
            let kept = *kept;
            removed += 1;
            self.entries[index].record.dropped = Some(removed);
            self.mark(index, TrimStrategy::Dropped);
            // `render::memory` rebuilds the left-out line: "k of total" with the new k.
            let Some(rendered) = render::memory(memory, kept) else {
                break;
            };
            self.entries[index].rendered = rendered;
            self.re_estimate(index);
            if self.deficit() <= 0 {
                return;
            }
        }
        // Nothing left: tokens_after 0, strategy dropped, trimmed; the separator goes with it.
        self.drop_section(index);
    }

    /// MOD-139 M3 D5 (blueprint P-20): integrate's done parts, three rungs, each walking the parts
    /// **last first** and stopping the moment the deficit clears. Rung 1 head+tails each body to
    /// the document floor (`HeadTail`, elided lines and bytes summed over the cuts); rung 2 drops
    /// the bodies, keeping each block's key, title, tips and stat (`Dropped`, `dropped` counting
    /// bodies); rung 3 drops the section, its separator with it. The last rung's strategy wins.
    ///
    /// Renders from `self.inputs.spec.parts`, the **masked** spec, so no rung can bring an unmasked
    /// byte back (review C-1), and each cut is priced by re-rendering the whole section with that
    /// part cut and measuring its span, the arithmetic `re_estimate` records with (M-3).
    fn trim_parts(&mut self) {
        let Some(index) = self.live_index(&SectionName::Parts) else {
            return;
        };
        let Source::Parts(states) = &self.entries[index].source else {
            return;
        };
        let mut states = states.clone();
        let parts = &self.inputs.spec.parts;
        let (est, weight) = (self.est, self.entries[index].weight);

        let mut lines = self.entries[index].record.elided_lines.unwrap_or(0);
        let mut bytes = self.entries[index].record.elided_bytes.unwrap_or(0);
        for part in (0..parts.len()).rev() {
            if self.deficit() <= 0 {
                return;
            }
            if states[part] != PartState::Full {
                continue;
            }
            let Some(body) = render::part_body(&parts[part]) else {
                continue;
            };
            let floor = floor_for(&body, DOCUMENT_FLOOR_LINES, DOCUMENT_FLOOR_PERCENT);
            let measure = |candidate: &str| {
                let mut trial = states.clone();
                trial[part] = PartState::Cut(candidate.to_owned());
                render::parts(parts, &trial).map_or(0, |section| span_tokens(est, &section, weight))
            };
            let Some((cut, cut_lines, cut_bytes)) =
                head_tail(&body, floor, self.deficit(), &measure)
            else {
                continue;
            };
            states[part] = PartState::Cut(cut);
            lines = lines.saturating_add(cut_lines);
            bytes = bytes.saturating_add(cut_bytes);
            self.entries[index].record.elided_lines = Some(lines);
            self.entries[index].record.elided_bytes = Some(bytes);
            self.mark(index, TrimStrategy::HeadTail);
            self.render_parts(index, &states);
        }

        let mut dropped = self.entries[index].record.dropped.unwrap_or(0);
        for part in (0..parts.len()).rev() {
            if self.deficit() <= 0 {
                return;
            }
            if states[part] == PartState::Bare || render::part_body(&parts[part]).is_none() {
                continue;
            }
            states[part] = PartState::Bare;
            dropped += 1;
            self.entries[index].record.dropped = Some(dropped);
            self.mark(index, TrimStrategy::Dropped);
            self.render_parts(index, &states);
        }

        if self.deficit() > 0 {
            self.drop_section(index);
        }
    }

    /// Re-renders the `parts` section at `index` in `states` and re-measures it.
    fn render_parts(&mut self, index: usize, states: &[PartState]) {
        if let Some(rendered) = render::parts(&self.inputs.spec.parts, states) {
            self.entries[index].rendered = rendered;
        }
        self.entries[index].source = Source::Parts(states.to_vec());
        self.re_estimate(index);
    }

    /// §4.3's depth ladder, one rung at a time with re-estimation after each (§4.4's `upstream`).
    fn trim_upstream(&mut self) {
        let Some(index) = self.live_index(&SectionName::Upstream) else {
            return;
        };
        let rows = self.inputs.upstream.len();
        let mut stubbed = 0u32;
        let mut dropped = 0u32;
        // (a) depth-2 summaries degrade, (b) depth-2 rows go, (c) depth-1 summaries degrade.
        for rung in 0..3u8 {
            for row in 0..rows {
                if self.deficit() <= 0 {
                    return;
                }
                let entry = &self.inputs.upstream[row];
                let Source::Upstream(states) = &mut self.entries[index].source else {
                    return;
                };
                let state = states[row];
                let next = match rung {
                    0 if entry.depth >= 2 && state == UpstreamState::Summary => {
                        stubbed += 1;
                        UpstreamState::Pending
                    }
                    1 if entry.depth >= 2 && state != UpstreamState::Dropped => {
                        dropped += 1;
                        UpstreamState::Dropped
                    }
                    2 if entry.depth <= 1 && state == UpstreamState::Summary => {
                        stubbed += 1;
                        UpstreamState::Pending
                    }
                    _ => continue,
                };
                states[row] = next;
                let states = states.clone();
                // The counters go in **before** the render is asked for. The drop that empties the
                // section is the one that renders `None`, so counting after the render always lost
                // exactly that row and left `dropped` one short (review finding L-1).
                self.entries[index].record.stubbed = (stubbed > 0).then_some(stubbed);
                self.entries[index].record.dropped = (dropped > 0).then_some(dropped);
                self.mark(index, TrimStrategy::StubLadder);
                let Some(rendered) = render::upstream(self.inputs.upstream, &states) else {
                    break;
                };
                self.entries[index].rendered = rendered;
                self.re_estimate(index);
            }
        }
        // The floor is every surviving row as a one-liner; still over, and the section goes.
        if self.deficit() > 0 {
            self.drop_section(index);
        }
    }

    /// Full diff, then the stat alone, then the section (§4.2's `previous_diff` row).
    fn trim_diff(&mut self, name: &SectionName) {
        let Some(index) = self.live_index(name) else {
            return;
        };
        // Enumerated rather than `_ =>`: a section name added to §4.2's vocabulary must be placed
        // in this ladder deliberately, not silently fall through to the handoff's diff (L-3).
        let block = match name {
            SectionName::PreviousDiff => self.inputs.spec.previous_diff.as_ref(),
            SectionName::DiffSoFar => self
                .inputs
                .spec
                .handoff
                .as_ref()
                .and_then(|handoff| handoff.diff_so_far.as_ref()),
            SectionName::Template
            | SectionName::Persona
            | SectionName::Memory
            | SectionName::Part
            | SectionName::Premerge
            | SectionName::Parts
            | SectionName::Item
            | SectionName::Documents(_)
            | SectionName::Upstream
            | SectionName::Box
            | SectionName::Skills
            | SectionName::Commands
            | SectionName::Excerpts
            | SectionName::VerifyFailure
            | SectionName::CommandQueue
            | SectionName::JudgeTask
            | SectionName::JudgeCandidate(_)
            | SectionName::StepSummary
            | SectionName::FailureReason
            | SectionName::Output => None,
        };
        if let (Some(block), Source::Diff(false)) = (block, &self.entries[index].source) {
            self.entries[index].rendered = render::diff(name.clone(), block, true);
            self.entries[index].source = Source::Diff(true);
            self.mark(index, TrimStrategy::StatOnly);
            self.re_estimate(index);
        }
        if self.deficit() > 0 {
            self.drop_section(index);
        }
    }

    /// Tail-cut to 200 lines, keeping the tail, then the section (§4.4's `verify_failure` row).
    fn trim_verify_failure(&mut self) {
        let Some(index) = self.live_index(&SectionName::VerifyFailure) else {
            return;
        };
        if let Some(failure) = self.inputs.spec.verify_failure.clone() {
            let reclaim = self.deficit();
            let est = self.est;
            let weight = self.entries[index].weight;
            // The section is **re-rendered** from the cut output — the fence is a function of the
            // content and can change width as lines go — so the yardstick has to re-render too,
            // or the search would price a string the record never measures (M-3).
            let measure = |output: &str| {
                let mut candidate = failure.clone();
                candidate.output = output.to_owned();
                est.estimate(&render::wrap(&render::verify_failure(&candidate))) * weight
            };
            let normalised = render::normalise_newlines(&failure.output);
            if let Some((cut, lines, bytes)) = tail_cut(
                normalised.trim_end_matches('\n'),
                VERIFY_FLOOR_LINES,
                reclaim,
                &measure,
            ) {
                let mut trimmed = failure.clone();
                trimmed.output = cut;
                self.entries[index].rendered = render::verify_failure(&trimmed);
                self.entries[index].record.elided_lines = Some(lines);
                self.entries[index].record.elided_bytes = Some(bytes);
                self.mark(index, TrimStrategy::TailCut);
                self.re_estimate(index);
            }
        }
        if self.deficit() > 0 {
            self.drop_section(index);
        }
    }

    /// Head+tail every document to its floor in `input_kinds` order, then drop from the end of the
    /// order — never index 0, which §4.4 makes a stage-3 failure rather than a trim.
    fn trim_documents(&mut self) {
        let documents: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| matches!(entry.source, Source::Document(_)) && entry.alive)
            .map(|(index, _)| index)
            .collect();
        for index in &documents {
            if self.deficit() <= 0 {
                return;
            }
            self.head_tail_at(*index, DOCUMENT_FLOOR_LINES, DOCUMENT_FLOOR_PERCENT);
        }
        for index in documents.iter().rev() {
            if self.deficit() <= 0 {
                return;
            }
            if *index == documents[0] {
                // The first resolved kind is what the phase is working from.
                return;
            }
            self.drop_section(*index);
        }
    }

    /// §4.6a's isolate cap: each candidate gets an equal share of what the frame and the task left.
    fn trim_candidates(&mut self) {
        let candidates: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| matches!(entry.source, Source::Candidate(_, _)) && entry.alive)
            .map(|(index, _)| index)
            .collect();
        if candidates.is_empty() {
            return;
        }
        let task = self
            .entries
            .iter()
            .find(|entry| entry.record.name == SectionName::JudgeTask)
            .map_or(0, |entry| entry.record.tokens_after);
        let share = (self.target - self.template_tokens - task).max(0)
            / i64::try_from(candidates.len()).unwrap_or(1);
        for index in candidates {
            if self.entries[index].record.tokens_after <= share {
                continue;
            }
            let Source::Candidate(candidate, false) = self.entries[index].source else {
                continue;
            };
            self.entries[index].rendered =
                render::judge_candidate(&self.inputs.candidates[candidate], true);
            self.entries[index].source = Source::Candidate(candidate, true);
            self.mark(index, TrimStrategy::StatOnly);
            self.re_estimate(index);
            if self.entries[index].record.tokens_after > share {
                // MOD-4 reads a dropped candidate as "escalate to human selection" (`:891`), which
                // is a better outcome than judging a candidate the judge cannot see.
                self.drop_section(index);
            }
        }
    }

    /// Head+tail a section whose content is its body verbatim, by name.
    fn head_tail_in_place(&mut self, name: &SectionName, floor_lines: usize, percent: usize) {
        if let Some(index) = self.live_index(name) {
            self.head_tail_at(index, floor_lines, percent);
        }
    }

    /// Head+tail the section at `index`, recording the floor state even when it did not clear the
    /// deficit (§4.4 step 7).
    ///
    /// The search is handed [`Trimmer::re_estimate`]'s own arithmetic — the wrapped section times
    /// its weight — so "this cut reclaims the deficit" and "this section now costs that much less"
    /// are one statement rather than two that differ by a ceiling (M-3). `reclaim` is therefore the
    /// raw deficit rather than a per-weight share: the yardstick already carries the weight.
    fn head_tail_at(&mut self, index: usize, floor_lines: usize, percent: usize) {
        let reclaim = self.deficit();
        let content = self.entries[index].rendered.content.clone();
        let floor = floor_for(&content, floor_lines, percent);
        let measure = self.section_yardstick(index);
        let Some((cut, lines, bytes)) = head_tail(&content, floor, reclaim, &measure) else {
            return;
        };
        self.entries[index].rendered.content = cut;
        self.entries[index].record.elided_lines = Some(lines);
        self.entries[index].record.elided_bytes = Some(bytes);
        self.mark(index, TrimStrategy::HeadTail);
        self.re_estimate(index);
    }
}

/// The floor in lines: `percent` of the body, never fewer than `floor_lines`. `percent == 0` is a
/// flat floor.
fn floor_for(content: &str, floor_lines: usize, percent: usize) -> usize {
    let lines = content.split('\n').count();
    floor_lines.max(lines.saturating_mul(percent) / 100)
}

/// Keeps `⌈k/2⌉` lines of head and `⌊k/2⌋` of tail with one marker between, for the largest `k` in
/// `[floor_lines, n)` that reclaims `reclaim` tokens — or the floor itself when nothing does.
///
/// Head **and** tail rather than head alone, on the clearest published before-and-after in the
/// field: Codex's own PR describes the behaviour it replaced as "First 128 lines kept entirely,
/// regardless of size ... TAIL IS COMPLETELY LOST - error messages invisible to model"
/// (<https://github.com/openai/codex/pull/6476>).
///
/// `measure` is the caller's own yardstick and is what makes the reclaim honest (review finding
/// M-3). This search used to price a candidate cut over the **bare content** while
/// [`Trimmer::re_estimate`] recorded `est(wrap(section)) × weight`: two ceil-divisions and a fence
/// parity apart, so a cut the search believed reclaimed exactly the deficit could land a token
/// short. A 1-token residual after the last document's head+tail is precisely what sends
/// [`Trimmer::trim_documents`] into its drop loop, removing a section whole that never reached its
/// floor — which is not §4.4 step 7's "floor and then the drop", and is recorded as neither.
///
/// The search is binary because the cost is monotone in `k`: a 4 000-line document costs about
/// twelve measurements rather than 4 000. Returns `None` when the content is already at or under its
/// floor, or when the marker would cost more than the lines it replaces.
pub(crate) fn head_tail(
    content: &str,
    floor_lines: usize,
    reclaim: i64,
    measure: &dyn Fn(&str) -> i64,
) -> Option<(String, u32, u64)> {
    window(content, floor_lines, reclaim, measure, false)
}

/// The same search keeping the **tail**, with the marker first: command output puts the failure at
/// the end (§4.4's `verify_failure` row).
pub(crate) fn tail_cut(
    content: &str,
    floor_lines: usize,
    reclaim: i64,
    measure: &dyn Fn(&str) -> i64,
) -> Option<(String, u32, u64)> {
    window(content, floor_lines, reclaim, measure, true)
}

/// The shared search. `tail_only` picks between the two shapes.
fn window(
    content: &str,
    floor_lines: usize,
    reclaim: i64,
    measure: &dyn Fn(&str) -> i64,
    tail_only: bool,
) -> Option<(String, u32, u64)> {
    let lines: Vec<&str> = content.split('\n').collect();
    let total = lines.len();
    if total <= floor_lines || floor_lines == 0 && total < 2 {
        return None;
    }
    let full = measure(content);
    let budget = full - reclaim.max(0);
    let mut best: Option<usize> = None;
    let (mut low, mut high) = (floor_lines, total - 1);
    while low <= high {
        let mid = low + (high - low) / 2;
        if measure(&rebuild(&lines, mid, tail_only)) <= budget {
            best = Some(mid);
            low = mid + 1;
        } else if mid == 0 {
            break;
        } else {
            high = mid - 1;
        }
    }
    let kept = best.unwrap_or(floor_lines);
    let text = rebuild(&lines, kept, tail_only);
    if measure(&text) >= full {
        // The marker costs more than the lines it replaced: leave the content alone rather than
        // record a trim that made the prompt bigger.
        return None;
    }
    let elided: Vec<&&str> = elided_lines(&lines, kept, tail_only);
    let bytes: u64 = elided
        .iter()
        .map(|line| line.len() as u64 + 1)
        .sum::<u64>()
        .saturating_sub(u64::from(kept == 0));
    Some((text, u32::try_from(elided.len()).unwrap_or(u32::MAX), bytes))
}

/// The kept lines with the marker in place, for a given `k`.
fn rebuild(lines: &[&str], kept: usize, tail_only: bool) -> String {
    let total = lines.len();
    let dropped = total.saturating_sub(kept);
    let bytes: u64 = if tail_only {
        lines[..dropped].iter().map(|l| l.len() as u64 + 1).sum()
    } else {
        let head = kept.div_ceil(2);
        lines[head..total - (kept - head)]
            .iter()
            .map(|l| l.len() as u64 + 1)
            .sum()
    };
    let marker = render::elision_marker(u32::try_from(dropped).unwrap_or(u32::MAX), bytes);
    if tail_only {
        let mut out = marker;
        out.push('\n');
        out.push_str(&lines[dropped..].join("\n"));
        out
    } else {
        let head = kept.div_ceil(2);
        let tail = kept - head;
        let mut out = lines[..head].join("\n");
        out.push('\n');
        out.push_str(&marker);
        if tail > 0 {
            out.push('\n');
            out.push_str(&lines[total - tail..].join("\n"));
        }
        out
    }
}

/// Which lines `rebuild` left out, for the record's two numbers.
fn elided_lines<'a>(lines: &'a [&'a str], kept: usize, tail_only: bool) -> Vec<&'a &'a str> {
    let total = lines.len();
    let dropped = total.saturating_sub(kept);
    if tail_only {
        lines[..dropped].iter().collect()
    } else {
        let head = kept.div_ceil(2);
        lines[head..total - (kept - head)].iter().collect()
    }
}

/// Builds the record once the trim has run. One function, so `sections[0]` is `template` in every
/// role and every path (P-9).
#[expect(
    clippy::too_many_arguments,
    reason = "the record's nine inputs are nine different facts from one assembly; a struct \
              would be built at its one call site only"
)]
pub(crate) fn record(
    spec: &PromptSpec,
    template: &TemplateRef,
    template_tokens: i64,
    sections: Vec<Section>,
    skill_choices: Vec<SkillChoice>,
    undigested: Vec<UndigestedSpan>,
    excerpts: ExcerptAudit,
    memory: Option<MemoryAudit>,
    notes: Vec<String>,
) -> TrimRecord {
    let mut rows = Vec::with_capacity(sections.len() + 1);
    rows.push(Section::untouched(SectionName::Template, template_tokens));
    rows.extend(sections);
    TrimRecord {
        v: RECORD_VERSION,
        template: TemplateRecord {
            name: template.name.clone(),
            version: template.version,
            role: spec.role,
        },
        budget: spec.budget.tokens,
        budget_source: spec.budget.source,
        reserve: spec.budget.reserve(),
        target: spec.budget.target(),
        estimator: spec.estimator.id,
        estimated_before: rows.iter().map(|row| row.tokens_before).sum(),
        estimated_after: rows.iter().map(|row| row.tokens_after).sum(),
        sections: rows,
        skill_choices,
        mcp_choices: Vec::new(),
        command_choices: Vec::new(),
        env_choices: Vec::new(),
        undigested,
        memory,
        excerpts,
        notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(lines: usize) -> String {
        (0..lines)
            .map(|n| format!("line {n}: the recorder buffers rows and flushes on the boundary."))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_undigested_spelling_is_the_serde_one() {
        assert_eq!(
            serde_json::to_value(UndigestedSpan::BoxHostname).expect("a unit variant"),
            serde_json::json!(UndigestedSpan::BoxHostname.as_str())
        );
        assert_eq!(UndigestedSpan::BoxHostname.as_str(), "box.hostname");
    }

    #[test]
    fn the_three_orders_are_the_documented_ones() {
        assert_eq!(
            trim_order(TemplateRole::Phase),
            &[
                TrimStep::Excerpts,
                TrimStep::Memory,
                TrimStep::Upstream,
                TrimStep::PreviousDiff,
                TrimStep::VerifyFailure,
                TrimStep::Documents,
                TrimStep::Parts,
                TrimStep::Item,
            ]
        );
        assert_eq!(
            trim_order(TemplateRole::Judge),
            &[TrimStep::Candidates, TrimStep::JudgeTask]
        );
        assert_eq!(
            trim_order(TemplateRole::Handoff),
            &[
                TrimStep::DiffSoFar,
                TrimStep::StepSummary,
                TrimStep::Documents,
            ]
        );
    }

    /// The bare-content yardstick the window's own tests measure with.
    fn bare(est: TokenEstimator) -> impl Fn(&str) -> i64 {
        move |text: &str| est.estimate(text)
    }

    /// The yardstick the trimmer uses: the wrapped section, times how often the body places it.
    ///
    /// `item` rather than `documents:plan` on purpose. The wrapper adds a fixed 33 characters here
    /// (`<section name="item">\n` and `\n</section>`), and 33 is **not** a multiple of the
    /// estimator's 5-character prose quantum — so the two ceil-divisions genuinely drift apart. A
    /// wrapper whose length happened to be a multiple of 5 would make the bare and the wrapped
    /// difference agree by arithmetic accident, which is exactly why this defect is a lurker: it
    /// shows up on some sections and not on others.
    fn wrapped(est: TokenEstimator, weight: i64) -> impl Fn(&str) -> i64 {
        move |text: &str| {
            let section = Rendered {
                name: SectionName::Item,
                attrs: Vec::new(),
                content: text.to_owned(),
            };
            est.estimate(&render::wrap(&section)) * weight
        }
    }

    #[test]
    fn the_window_reclaims_in_the_units_the_record_re_measures() {
        // **M-3.** The search used to price a candidate over the **bare** content while
        // `re_estimate` recorded `est(wrap(section)) × weight`. Two ceil-divisions and a fence
        // parity apart, so a cut the search believed cleared the deficit exactly could land a token
        // short — and a 1-token residual after the last document's head+tail is what sends
        // `trim_documents` into its drop loop and removes a section that never reached its floor.
        //
        // The first half of this test *is* the defect: the same code, searched with one yardstick
        // and measured with the other, really does come up short. The second half is the fix.
        //
        // Short lines deliberately. A line is worth about one token here, so the search's chosen
        // `k` lands on the reclaim exactly rather than overshooting it by a 72-character line —
        // which is what makes the ±1 between the two ceil-divisions observable at all. A document
        // of short lines is not a contrived shape: a stat block, a checklist and a `--stat` summary
        // are all of them.
        let content: String = (0..400)
            .map(|n| format!("{n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let est = TokenEstimator::DEFAULT;
        let by_content = bare(est);
        let by_section = wrapped(est, 1);

        // A cut sitting on the floor — 40 kept lines plus the one marker line — gave everything it
        // has and is §4.4 step 7's legitimate "floor, and then the drop". Only a cut *above* its
        // floor that came up short is the defect.
        let at_floor = |cut: &str| cut.split('\n').count() <= 41;

        let mut short = 0usize;
        for reclaim in 1..=600 {
            if let Some((cut, _, _)) = head_tail(&content, 40, reclaim, &by_content)
                && !at_floor(&cut)
                && by_section(&content) - by_section(&cut) < reclaim
            {
                short += 1;
            }
        }
        assert!(
            short > 0,
            "the two yardsticks must really disagree above the floor, or this test proves nothing"
        );

        for reclaim in 1..=600 {
            let Some((cut, _, _)) = head_tail(&content, 40, reclaim, &by_section) else {
                continue;
            };
            let given = by_section(&content) - by_section(&cut);
            assert!(
                given >= reclaim || at_floor(&cut),
                "asked for {reclaim}, the section gave up {given} and was not at its floor"
            );
        }
    }

    #[test]
    fn head_tail_keeps_both_ends_and_counts_what_it_took() {
        let content = body(400);
        let est = TokenEstimator::DEFAULT;
        let (cut, lines, bytes) =
            head_tail(&content, 40, 2_000, &bare(est)).expect("400 lines can cut");
        assert!(cut.starts_with("line 0:"), "the head survives");
        assert!(cut.ends_with("line 399: the recorder buffers rows and flushes on the boundary."));
        assert!(cut.contains(&render::elision_marker(lines, bytes)));
        assert!(est.estimate(&cut) <= est.estimate(&content) - 2_000);
        // The marker's two numbers are the two the record stores: one string, never a parse.
        let elided: Vec<&str> = content
            .split('\n')
            .filter(|line| !cut.contains(line))
            .collect();
        assert_eq!(elided.len(), lines as usize);
        assert_eq!(
            bytes,
            elided.iter().map(|l| l.len() as u64 + 1).sum::<u64>()
        );
    }

    #[test]
    fn head_tail_stops_at_its_floor() {
        let content = body(400);
        let est = TokenEstimator::DEFAULT;
        // Ask for more than the section can ever give: it returns the floor, not `None`.
        let (cut, lines, _) =
            head_tail(&content, 100, 1_000_000, &bare(est)).expect("the floor cut");
        assert_eq!(lines, 300, "400 lines down to the 100-line floor");
        assert_eq!(cut.split('\n').count(), 101, "100 lines plus one marker");
        // And a section already at or under its floor is left alone rather than marked.
        assert!(head_tail(&body(40), 40, 10, &bare(est)).is_none());
        assert!(head_tail("", 0, 10, &bare(est)).is_none());
    }

    #[test]
    fn tail_cut_keeps_the_tail_and_puts_the_marker_first() {
        let content = body(400);
        let est = TokenEstimator::DEFAULT;
        let (cut, lines, _) =
            tail_cut(&content, 200, 1_000_000, &bare(est)).expect("the floor cut");
        assert_eq!(lines, 200);
        assert!(cut.starts_with("[... htui elided 200 lines /"));
        assert!(cut.ends_with("line 399: the recorder buffers rows and flushes on the boundary."));
        assert!(!cut.contains("line 0:"), "the head is what went");
    }

    #[test]
    fn the_floor_is_a_percentage_with_a_minimum() {
        assert_eq!(floor_for(&body(400), 40, 25), 100);
        assert_eq!(floor_for(&body(40), 40, 25), 40, "the minimum wins");
        assert_eq!(floor_for(&body(400), 20, 0), 20, "a flat floor");
    }

    /// MOD-127 M2 D10: a choice serialises by names and snake_case words only.
    #[test]
    fn an_mcp_choice_serialises_names_only() {
        let rendered = McpChoice {
            server: McpServerId::new(),
            name: "docs".to_owned(),
            level: BindingLevel::Project,
            activation: Activation::Always,
            active: true,
            outcome: McpOutcome::Rendered,
        };
        let skipped = McpChoice {
            outcome: McpOutcome::Skipped(SkipReason::SecretMissing("DOCS_KEY".to_owned())),
            ..rendered.clone()
        };
        let json = serde_json::to_value([&rendered, &skipped]).expect("encodes");
        assert_eq!(json[0]["outcome"], serde_json::json!("rendered"));
        assert_eq!(
            json[1]["outcome"],
            serde_json::json!({"skipped": {"secret_missing": "DOCS_KEY"}})
        );
        for (reason, word) in [
            (SkipReason::Off, "off"),
            (SkipReason::AgentUnsupported, "agent_unsupported"),
            (SkipReason::TransportUnsupported, "transport_unsupported"),
            (SkipReason::ReservedName, "reserved_name"),
        ] {
            assert_eq!(serde_json::to_value(&reason).expect("encodes"), word);
            assert_eq!(reason.describe(), word);
        }
        let back: McpChoice = serde_json::from_value(json[1].clone()).expect("decodes");
        assert_eq!(back, skipped);
    }

    /// MOD-127 M3 D10: a command or env choice serialises by names and snake_case words only; an
    /// env key names where it came from (a literal, or the **name** of a project secret) and the
    /// preset that replaced it, never a value.
    #[test]
    fn command_choices_and_env_choices_serialise_names_only() {
        let command = CommandChoice {
            command: CommandId::new(),
            name: "audit".to_owned(),
            level: BindingLevel::Phase,
            activation: Activation::Always,
            active: true,
            outcome: CommandOutcome::Rendered,
        };
        let not_placed = CommandChoice {
            outcome: CommandOutcome::Skipped(SkipReason::NotPlaced),
            ..command.clone()
        };
        let json = serde_json::to_value([&command, &not_placed]).expect("encodes");
        assert_eq!(json[0]["outcome"], serde_json::json!("rendered"));
        assert_eq!(
            json[1]["outcome"],
            serde_json::json!({"skipped": "not_placed"})
        );
        assert_eq!(json[0]["level"], serde_json::json!("phase"));
        assert_eq!(SkipReason::NotPlaced.describe(), "not_placed");
        let back: CommandChoice = serde_json::from_value(json[1].clone()).expect("decodes");
        assert_eq!(back, not_placed);

        let env = EnvChoice {
            preset: EnvPresetId::new(),
            name: "ci".to_owned(),
            level: BindingLevel::Project,
            activation: Activation::Always,
            active: true,
            outcome: EnvOutcome::Applied,
            keys: vec![
                EnvKeyChoice {
                    key: "RUST_LOG".to_owned(),
                    from: EnvSource::Literal,
                    replaced_by: None,
                },
                EnvKeyChoice {
                    key: "CI_TOKEN".to_owned(),
                    from: EnvSource::Secret("ci-token".to_owned()),
                    replaced_by: Some("release".to_owned()),
                },
            ],
        };
        let skipped = EnvChoice {
            outcome: EnvOutcome::Skipped(SkipReason::SecretMissing("ci-token".to_owned())),
            keys: Vec::new(),
            ..env.clone()
        };
        let json = serde_json::to_value([&env, &skipped]).expect("encodes");
        assert_eq!(json[0]["outcome"], serde_json::json!("applied"));
        assert_eq!(
            json[0]["keys"],
            serde_json::json!([
                {"key": "RUST_LOG", "from": "literal", "replaced_by": null},
                {"key": "CI_TOKEN", "from": {"secret": "ci-token"}, "replaced_by": "release"},
            ])
        );
        assert_eq!(
            json[1]["outcome"],
            serde_json::json!({"skipped": {"secret_missing": "ci-token"}})
        );
        let keys: Vec<&str> = json[0]
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        for key in [
            "preset",
            "name",
            "level",
            "activation",
            "active",
            "outcome",
            "keys",
        ] {
            assert!(keys.contains(&key), "{key} in {keys:?}");
        }
        assert_eq!(keys.len(), 7, "{keys:?}");
        let back: EnvChoice = serde_json::from_value(json[0].clone()).expect("decodes");
        assert_eq!(back, env);
    }
}
