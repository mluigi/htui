//! The prompt assembler: everything pure (ANA-5 §4.8 `:1458-1477`).
//!
//! ANA-5 §4.8 split the prompt builder along the dependency test ANA-4 §8 applied to the JSON-RPC
//! SDK. The pure half lives here, in `htui-core`, because that is the only crate both MOD-2 and
//! MOD-9 reach without a new edge: MOD-9's template editor lives in `crates/htui`, which depends on
//! `htui-core` and `htui-store` and on neither `htui-agent` nor `htui-orch`, while MOD-4 needs the
//! same one assembler for the judge and handoff prompts. The I/O half — the repository walk and the
//! per-file read behind [`crate::prompt`]'s excerpt section — is deliberately **not** here: this
//! crate contains no `std::fs` at all, and `htui_agent::excerpt` owns that side.
//!
//! One assembler, three roles (ANA-5 §7): a phase step's prompt, the judge's, and the handoff's.
//! `assemble()` is pure by contract (ANA-5 invariant 2 `:1975-1976`) — no store handle, no I/O, no
//! clock, and no map iteration order reaches the rendered bytes — which is what makes a prompt
//! digest reproducible on any box.
//!
//! Milestone 9 builds this module in pieces. T59 landed the two leaves that depend on nothing:
//! [`template`], the `{{name}}` scanner and its closed per-role placeholder sets, and [`estimate`],
//! the `chars-v2` token estimator every budget decision is measured with. T60 landed [`defaults`].
//! T64 landed the input surface — [`PromptSpec`] and everything it owns — plus [`render`], the
//! per-section renderers, and [`digest`], the canonical form and its hash. T65 landed [`assemble`]
//! itself, [`trim`]'s five-step order and its record, and [`settings`]'s budget chain. T66 lands
//! [`excerpt`]'s five-tier ranker, its [`ExcerptProvider`](excerpt::ExcerptProvider) seam and
//! [`excerpt::select`], whose filesystem half is `htui_agent::excerpt`. MOD-7 milestone 4 adds
//! [`excerpt_residual`] (D118), [`drop_unmaskable_excerpts`] (D129) and
//! [`withhold_unmaskable_notes`] (P-2), and MOD-9 milestone 5 adds [`drop_unmaskable_files`]
//! (MOD-9 D116), which the shared pass `htui_agent::excerpt::step_pass` uses. It is the one pass
//! both the engine's phase prompt and the Backlog preview run, and a caller with no readable root
//! gets the empty audit from it. MOD-55 adds [`edit_help`], the fixed prompt and reply parser of
//! the editors' agent help, and [`scrub_section`]. MOD-118 M3 adds [`requirement_rewrite`], the
//! fixed prompt and reply parser of the new-requirement modal's rewrite turn. MOD-136 M3 adds
//! [`coordinator`], the opening prompt of a coordinator turn, fitted to a byte budget.

pub mod coordinator;
pub mod defaults;
pub mod digest;
pub mod edit_help;
pub mod estimate;
pub mod excerpt;
pub mod memory;
pub mod render;
pub mod requirement_rewrite;
pub mod settings;
pub mod template;
pub mod trim;

#[cfg(feature = "test-support")]
pub mod fixtures;

pub use defaults::{COMMAND_QUEUE_TEXT, COMMANDS_LEAD, DEFAULT_TEMPLATES, body_of};
pub use estimate::TokenEstimator;
pub use excerpt::ExcerptSet;
pub use memory::{MEMORY_PREAMBLE, MEMORY_TOKEN_CAP, select as select_memory};
pub use settings::{
    Budget, BudgetSource, DEFAULTS, Defaults, LightModel, Rungs, SPECS, SettingKey, SettingKind,
    SettingSpec, resolve_light_model, resolve_memory_suspect_retire_days, rung_refusal, validate,
};
pub use template::{ParsedTemplate, Placeholder, Span, TemplateError, TemplateRole, parse};
pub use trim::{
    CommandChoice, CommandOutcome, EnvChoice, EnvKeyChoice, EnvOutcome, EnvSource, McpChoice,
    McpOutcome, MemoryAudit, MemoryShown, Section, SectionEntry, SkipReason, TrimRecord,
    TrimStrategy, UndigestedSpan,
};

use std::collections::BTreeMap;

use serde::{Serialize, Serializer};
use serde_json::Value;

use crate::model::box_::BoxProfile;
use crate::model::ids::CommandId;
use crate::model::link::UpstreamEntry;
use crate::model::memory::SnapshotMemory;
use crate::model::persona::SnapshotPersona;
use crate::model::run::{PartMerge, PremergeReport, SnapshotPart};
use crate::model::skill::{Activation, BindingLevel, BoundSkill, SkillChoice, StepFiles, select};
use crate::prompt::render::{HostnameLine, Rendered};
use crate::prompt::trim::{Inputs, Trimmer};
use crate::scrub::Scrubber;

/// Everything the assembler needs, and nothing it must not have (ANA-5 §8 `:1917-1942`).
///
/// Note what is **absent**: no store handle, no `RunId`, no `StepId`, no `Vec<SessionEvent>`, no
/// clock. ANA-5 §4.7 rule 8 makes "two **compete** candidates assemble the same bytes" a property
/// of the type rather than of the code, so a run id cannot reach a rendered byte because there is
/// nowhere to put one; a divided node's parts differ in their `part` section only (MOD-139 D10).
/// The handoff role takes a [`StepSummary`] the caller built from the step's own events, which is
/// the one place transcript-derived text enters, and it enters already summarised (§4.2
/// `:587-589`).
#[derive(Debug, Clone, PartialEq)]
pub struct PromptSpec {
    /// Which closed placeholder set [`body`](Self::body) was parsed against.
    pub role: TemplateRole,
    /// The pinned `prompt_template` row, recorded in `trim_record.template` (§4.7 rule 9).
    pub template: TemplateRef,
    /// `prompt_template.body` of that version. The frame every section is substituted into.
    pub body: String,
    /// `<project.slug>:<item.key>`.
    pub item_key: String,
    /// `item.title`, raw; the render collapses and truncates it.
    pub item_title: String,
    /// `item_kind.name`.
    pub item_kind: String,
    /// `item.body`, verbatim.
    pub item_body: String,
    /// `ResolvedPhase.name`.
    pub phase: String,
    /// `ResolvedPhase.output_kind`; `None` substitutes the empty string.
    pub output_kind: Option<String>,
    /// `run_step.attempt`, 1-based.
    pub attempt: i32,
    /// The `input_kinds` resolution: one winner per kind, in `input_kinds` order (§4.7 rule 3).
    pub documents: Vec<InputDocument>,
    /// §4.3's walk, already in canonical order (§4.7 rule 2); `assemble()` re-sorts anyway.
    pub upstream: Vec<UpstreamEntry>,
    /// The §4.2 box projection. Carries no path, by type (`BoxProfile` drops `box_tool.path`).
    pub box_profile: BoxProfile,
    /// `project.settings.box_hostname`, resolved by the caller (MOD-33 D267, D268): whether the box
    /// section names the hostname. `true` renders it and keeps it out of the digest (D263);
    /// `false` omits the line and neither masks nor scans the value (D269), as does a body that
    /// places no `{{box}}` whatever the switch says.
    pub box_hostname: bool,
    /// The step's skill candidates, resolved by `model::skill::resolve`: global, project and phase
    /// attachments, most specific winning, inactive ones included. The assembler collapses and
    /// selects (MOD-9 D43).
    pub skills: Vec<BoundSkill>,
    /// MOD-127 M3 D9: the step's commands as the run froze them, `off` ones included. The active
    /// ones render as the protected `commands` section where the body places `{{commands}}`, by
    /// name bytes; every one is recorded in `trim_record.command_choices`. Empty renders exactly
    /// as before.
    pub commands: Vec<FrozenCommand>,
    /// MOD-26 D13: the phase's persona, rendered as the protected `persona` section ahead of
    /// the template body. `None` — every judge, handoff and preview spec and every persona-less
    /// phase — renders exactly as before (I-7).
    pub persona: Option<PersonaBlock>,
    /// MOD-163 D14/D18: the run's frozen memory, rendered as the internal `memory` section after
    /// the persona and before the body. `None` for every judge, handoff, preview-without-entries
    /// and fixture spec, and for a run started before MOD-163; renders exactly as before (I-7).
    /// Rendered only for a Phase spec (blueprint P-5).
    pub memory: Option<SnapshotMemory>,
    /// MOD-139 M2 D10: the divided part this session works, rendered as the internal `part`
    /// section after persona and memory and before the body. `None` everywhere but a part's
    /// session; rendered for a Phase spec only.
    pub part: Option<PartBlock>,
    /// MOD-139 M3 D5: integrate's pre-merge report, rendered as the internal protected `premerge`
    /// section after `part`. `None` everywhere but an integrate session; rendered for a Phase spec
    /// with at least one repo only (blueprint P-10).
    pub premerge: Option<PremergeReport>,
    /// MOD-139 M3 D5: the done parts integrate merges, rendered as the internal trimmable `parts`
    /// section after `premerge`. Empty everywhere but an integrate session; Phase spec only.
    pub parts: Vec<IntegratePart>,
    /// §4.5's read and windowed excerpts, with the audit half the ranker filled.
    pub excerpts: ExcerptSet,
    /// MOD-9 D110/D117: the F2 file set a `glob` attachment matches against — the excerpt walk's
    /// listing under the step's roots, narrowed to `touched_paths`, plus the previous attempt's
    /// changed paths, already scrub-filtered (D116). `StepFiles::default()` reaches no repo, so a
    /// `glob` winner records `no_path`: the judge's, the handoff's, every hand-built spec's.
    pub step_files: StepFiles,
    /// Whether `R-MCP-4`'s `command_run` exposure is on for this phase (§4.2 `:484`).
    pub command_queue: bool,
    /// MOD-11 D19: render the protected `output` trailer naming `document_write`. The engine sets
    /// it when a tool host serves the session and the phase has an output kind; fixtures and the
    /// preview leave it `false`, which renders byte-identically to before (B-7).
    pub document_tool: bool,
    /// The previous attempt's verification output; `None` on attempt 1.
    pub verify_failure: Option<VerifyFailure>,
    /// The previous attempt's diff; `None` on attempt 1.
    pub previous_diff: Option<DiffBlock>,
    /// `Some` if and only if `role == Judge`.
    pub judge: Option<JudgeInputs>,
    /// `Some` if and only if `role == Handoff`.
    pub handoff: Option<HandoffInputs>,
    /// The resolved budget and its provenance (§4.4 step 1).
    pub budget: Budget,
    /// `app_setting.max_skill_tokens`, resolved by the caller (§4.2's aggregate cap).
    pub max_skill_tokens: i64,
    /// The estimator every figure in the record is by, and no other (§5.1).
    pub estimator: TokenEstimator,
    /// Caller notes that are not errors — a clamped `hops`, a stand-in the preview substituted.
    /// Copied into `trim_record.notes` first, before the assembler's own.
    pub notes: Vec<String>,
}

/// MOD-127 M3 D9: one command of a step, as its run froze it (`SnapshotCommand` and its pick).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrozenCommand {
    /// `command.id`.
    pub id: CommandId,
    /// `command.name`: the `/<name>` the agent is told to follow.
    pub name: String,
    /// `command.body`, inlined whole: protected, never trimmed, capped on write.
    pub body: String,
    /// The level of the attachment that won.
    pub level: BindingLevel,
    /// Whether it renders: the winning attachment is not `off`.
    pub active: bool,
}

/// The pinned template row, recorded so a digest can be traced back to the bytes that produced it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TemplateRef {
    /// `prompt_template.name`.
    pub name: String,
    /// `prompt_template.version`. Never `latest`: invariant 10 pins it into the snapshot.
    pub version: i32,
}

/// MOD-26 D13: what the persona frame renders — a frozen persona's name and body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonaBlock {
    /// `SnapshotPersona.name`, the section's `persona` attribute.
    pub name: String,
    /// `SnapshotPersona.body`, the section's content.
    pub body: String,
}

impl From<&SnapshotPersona> for PersonaBlock {
    fn from(persona: &SnapshotPersona) -> Self {
        Self {
            name: persona.name.clone(),
            body: persona.body.clone(),
        }
    }
}

/// MOD-26 D13, B-17: the bytes between the persona frame and the template body, counted in the
/// frame's estimate.
pub const PERSONA_SEPARATOR: &str = "\n\n";

/// MOD-139 M2 D10: what the internal `part` section renders — one divided part's brief.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartBlock {
    /// `SnapshotPart.key`, the section's `key` attribute.
    pub key: String,
    /// `SnapshotPart.title`, the section's `title` attribute.
    pub title: String,
    /// `SnapshotPart.brief`, the section's first block.
    pub brief: String,
    /// `SnapshotPart.owned_paths`, one `- <path>` line each under `Owned paths:`.
    pub owned_paths: Vec<String>,
    /// `SnapshotPart.acceptance`, under `Acceptance:`.
    pub acceptance: Option<String>,
}

impl From<&SnapshotPart> for PartBlock {
    fn from(part: &SnapshotPart) -> Self {
        Self {
            key: part.key.clone(),
            title: part.title.clone(),
            brief: part.brief.clone(),
            owned_paths: part.owned_paths.clone(),
            acceptance: part.acceptance.clone(),
        }
    }
}

/// MOD-139 M2 D10: the blank line after the part section, counted in the frame (persona's rule,
/// B-17): the section is protected and never dropped.
pub const PART_SEPARATOR: &str = "\n\n";

/// MOD-139 M3 D5: one done part as integrate's `parts` section renders it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegratePart {
    /// `SnapshotPart.key`, the block's `key` attribute.
    pub key: String,
    /// `SnapshotPart.title`, the block's `title` attribute.
    pub title: String,
    /// `(repo name, tip)` per repo the part committed to, report order; empty = no commits.
    pub tips: Vec<(String, String)>,
    /// `Isolator::diff` over the part's rows; rendered stat-only. `None` when it answered none
    /// or failed (a trim note, as a forwarded diff's error is).
    pub diff: Option<DiffBlock>,
    /// The part's highest-version output document body; `None` renders no body.
    pub body: Option<String>,
}

/// MOD-139 M3 D5: the blank line after `premerge`, counted in the **frame** whenever the section
/// renders (protected, never dropped: [`PART_SEPARATOR`]'s rule).
pub const PREMERGE_SEPARATOR: &str = "\n\n";

/// MOD-139 M3 D5: the blank line after `parts`, counted in the section's **own span**, written by
/// `substitute` only while the section is live ([`MEMORY_SEPARATOR`]'s rule).
pub const PARTS_SEPARATOR: &str = "\n\n";

/// MOD-139 M3 D4: integrate's item note, the `premerge` section's own text under one header line;
/// `None` for a report with no repo (blueprint P-10). One renderer for the note and the section
/// ([`render::premerge_content`]), so the two cannot drift: the same order, the same 20-path cap.
#[must_use]
pub fn premerge_note(node: &str, attempt: i32, report: &PremergeReport) -> Option<String> {
    if report.repos.is_empty() {
        return None;
    }
    Some(format!(
        "premerge `{node}` attempt {attempt}:\n{}",
        render::premerge_content(report)
    ))
}

/// MOD-163 D14 (C8 option a): the blank line between the memory section and what follows it.
/// Counted in the **memory section's own span**, not the frame, so dropping the section drops it
/// and `estimated_after` describes only sent bytes.
pub const MEMORY_SEPARATOR: &str = "\n\n";

/// MOD-11 D19, B-7: the bytes between the template body and the `output` trailer, counted in the
/// frame's estimate.
pub const OUTPUT_SEPARATOR: &str = "\n\n";

/// One resolved input document: the winner of its kind (§4.7 rule 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDocument {
    /// `document.kind`; also the `documents:<kind>` section-name suffix.
    pub kind: String,
    /// `document.version` of the winning row.
    pub version: i32,
    /// `document.body`, verbatim.
    pub body: String,
}

/// The previous attempt's verification output (§4.2). Command output, not a transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyFailure {
    /// The verification command's exit code.
    pub exit_code: i32,
    /// Its captured output.
    pub output: String,
}

/// A diff at three sizes: the range attribute, the stat, the unified text.
///
/// Three fields rather than one because the trim ladder of §4.4 degrades a diff to its stat, and a
/// stat that had to be re-derived from the unified text at trim time would be a parser in the
/// assembler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffBlock {
    /// `<before_hash>..<after_hash>`, the `range` attribute.
    pub range: String,
    /// The `--stat` summary.
    pub stat: String,
    /// The unified diff.
    pub diff: String,
}

/// The judge role's inputs (§4.6a).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JudgeInputs {
    /// The judged step's stored `prompt` text, **replayed** rather than re-assembled (`:1256-1263`).
    pub task: String,
    /// One per surviving candidate.
    pub candidates: Vec<JudgeCandidate>,
    /// Whether this is the second judge call, whose candidate order is reversed (§4.7 rule 6).
    pub reverse: bool,
}

/// One fan-out candidate the judge compares (§4.6a, `docs/ANA-2.md:828`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JudgeCandidate {
    /// `run_step.fan_out_index`. The one place §4.7 rule 8 lets an index be rendered: two
    /// **compete** candidates assemble the same bytes; a divided node's parts differ in their
    /// `part` section only (MOD-139 D10).
    pub fanout_index: i32,
    /// `Some(true)` renders `verify="pass"`, `Some(false)` `verify="fail"`, `None` omits it.
    pub verify: Option<bool>,
    /// The verification exit code; `None` omits the attribute.
    pub exit_code: Option<i32>,
    /// The candidate's output document.
    pub document: Option<InputDocument>,
    /// The candidate's diff.
    pub diff: Option<DiffBlock>,
    /// The tail of its verification output.
    pub verification_tail: Option<String>,
}

/// The handoff role's inputs (§4.6c).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffInputs {
    /// The abandoned step's own events, already summarised by [`StepSummary::from_events`].
    pub step_summary: StepSummary,
    /// `before_hash..HEAD` of the abandoned step.
    pub diff_so_far: Option<DiffBlock>,
    /// `run.failure` or the gate note: the reason the handoff prompt exists.
    pub failure_reason: String,
}

/// §4.6(c)'s deterministic summary of one step's own events (`:1301-1318`).
///
/// Built by [`StepSummary::from_events`]; the assembler itself never sees an event, which is what
/// keeps `R-PRM-1`'s "never raw transcripts" true even for the one prompt built from a transcript.
/// `R-ID-6` is the other half: no model summarises a step in order to restart it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StepSummary {
    /// How many turns the step ran, the `turns` attribute.
    pub turns: u32,
    /// How many `session_event` rows it produced, the `events` attribute.
    pub events: u32,
    /// `(tool_kind, count)` in first-seen order.
    pub tool_calls: Vec<(String, u32)>,
    /// `edit_proposal` payload paths, first-seen order, deduped.
    pub files_edited: Vec<String>,
    /// One rendered line per `error` row.
    pub errors: Vec<String>,
    /// The last `assistant_text` payload's `text`, head+tail windowed.
    pub last_assistant_tail: String,
}

/// The closed section vocabulary of §4.2 as a type.
///
/// `Box` is a variant here and `Box<T>` is in the Rust prelude: never glob-import this enum.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SectionName {
    /// The frame's literal spans. Always the first `sections[]` entry (P-9).
    Template,
    /// The persona frame (MOD-26 D13). Always `sections[1]` when present: `template` keeps
    /// `sections[0]`, P-9.
    Persona,
    /// MOD-163 D14: project memory. `sections[1]` without a persona, `sections[2]` with one (P-9).
    Memory,
    /// MOD-139 M2 D10: a divided part's brief. Recorded after `persona` and `memory`, before the
    /// body's spans; protected.
    Part,
    /// MOD-139 M3 D5: integrate's pre-merge report. Recorded after `part`, before `parts`;
    /// protected.
    Premerge,
    /// MOD-139 M3 D5: the done parts integrate merges. Recorded after `premerge`, before the
    /// body's spans; trimmable (`TrimStep::Parts`).
    Parts,
    /// `item.body`.
    Item,
    /// One per resolved input kind; the payload is `document.kind`.
    Documents(String),
    /// §4.3's walk.
    Upstream,
    /// The §4.2 box projection.
    Box,
    /// The `R-SKL-2` resolution.
    Skills,
    /// MOD-127 M3 D9: the step's active toolbox commands; protected.
    Commands,
    /// §4.5's file excerpts.
    Excerpts,
    /// The previous attempt's verification output.
    VerifyFailure,
    /// The previous attempt's diff.
    PreviousDiff,
    /// `R-MCP-4`'s two sentences.
    CommandQueue,
    /// Judge only: the replayed task.
    JudgeTask,
    /// Judge only, one per candidate; the payload is the `fan_out_index`.
    JudgeCandidate(i32),
    /// Handoff only: §4.6(c)'s summary.
    StepSummary,
    /// Handoff only: this step's diff so far.
    DiffSoFar,
    /// Handoff only: why the step was abandoned.
    FailureReason,
    /// MOD-11 D19: the trailer naming the `document_write` tool. Always the last section when
    /// present, rendered after the body's spans (B-7).
    Output,
}

impl SectionName {
    /// The one spelling: the `name="…"` attribute and the `sections[].name` key (§4.2 `:554-576`).
    #[must_use]
    pub fn render(&self) -> String {
        match self {
            Self::Template => "template".to_owned(),
            Self::Persona => "persona".to_owned(),
            Self::Memory => "memory".to_owned(),
            Self::Part => "part".to_owned(),
            Self::Premerge => "premerge".to_owned(),
            Self::Parts => "parts".to_owned(),
            Self::Item => "item".to_owned(),
            Self::Documents(kind) => format!("documents:{kind}"),
            Self::Upstream => "upstream".to_owned(),
            Self::Box => "box".to_owned(),
            Self::Skills => "skills".to_owned(),
            Self::Commands => "commands".to_owned(),
            Self::Excerpts => "excerpts".to_owned(),
            Self::VerifyFailure => "verify_failure".to_owned(),
            Self::PreviousDiff => "previous_diff".to_owned(),
            Self::CommandQueue => "command_queue".to_owned(),
            Self::JudgeTask => "judge_task".to_owned(),
            Self::JudgeCandidate(index) => format!("judge_candidate:{index}"),
            Self::StepSummary => "step_summary".to_owned(),
            Self::DiffSoFar => "diff_so_far".to_owned(),
            Self::FailureReason => "failure_reason".to_owned(),
            Self::Output => "output".to_owned(),
        }
    }

    /// Whether the trimmer may never take a token from this section (§4.4 `:824-830`).
    ///
    /// `failure_reason` is protected in a handoff prompt and is not renderable anywhere else, so
    /// the role argument is what keeps the set honest rather than a comment.
    #[must_use]
    pub const fn is_protected(&self, role: TemplateRole) -> bool {
        match self {
            Self::Template
            | Self::Persona
            | Self::Part
            | Self::Premerge
            | Self::Box
            | Self::Skills
            | Self::Commands
            | Self::CommandQueue
            | Self::Output => true,
            Self::FailureReason => matches!(role, TemplateRole::Handoff),
            _ => false,
        }
    }
}

impl core::fmt::Display for SectionName {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.render())
    }
}

impl Serialize for SectionName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.render())
    }
}

/// The assembled prompt: two canonical strings from one set of trimmed sections (§4.7 step 8 as
/// amended by MOD-33).
///
/// `text` is what is sent and what is persisted. `digest_text` is what is digested: the same text
/// with every undigested span's value replaced by its fixed stand-in — today only the box section's
/// hostname, as [`render::HOSTNAME_STAND_IN`] — and the two differ in exactly those spans, which
/// `trim.undigested` names. With no such span they are one string.
///
/// Canonicalising for the hash while sending the original bytes was considered and rejected: the
/// digest would then describe a string nobody was given. The digest text is not that option: it
/// differs from the sent text only in declared, recorded spans, never in formatting.
#[derive(Debug, Clone, PartialEq)]
pub struct AssembledPrompt {
    /// The canonical assembled prompt, as sent.
    pub text: String,
    /// The canonical text [`digest`](Self::digest) is over: [`text`](Self::text) with each span of
    /// `trim.undigested` replaced by its stand-in. Handed to the recorder, which hashes it (D271);
    /// never sent, never persisted.
    pub digest_text: String,
    /// `sha256` over [`digest_text`](Self::digest_text)'s UTF-8 bytes, lowercase hex, 64
    /// characters.
    pub digest: String,
    /// The record's own rows, kept here so a reader need not open the record.
    pub sections: Vec<Section>,
    /// `run_step.trim_record`.
    pub trim: TrimRecord,
}

impl AssembledPrompt {
    /// The `prompt` payload's `sections[]` — **the** one map (ANA-5 risk 12).
    ///
    /// Delegates to [`TrimRecord::section_entries`]; nothing else constructs a [`SectionEntry`].
    #[must_use]
    pub fn payload_sections(&self) -> Vec<SectionEntry> {
        self.trim.section_entries()
    }

    /// The same projection as JSON, ready for `Recorder::record_prompt`'s `sections` argument
    /// (`record.rs:571-575` takes the text and the array separately; this is the array).
    #[must_use]
    pub fn payload_sections_value(&self) -> Value {
        serde_json::to_value(self.payload_sections()).unwrap_or(Value::Null)
    }
}

/// Why a prompt could not be assembled. Every variant happens **before** a session starts.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AssembleError {
    /// Criterion 3's exact text: a `prompt_template` row that bypassed MOD-9's validator.
    ///
    /// Covers [`TemplateError::UnknownPlaceholder`] and [`TemplateError::WrongRole`] alike — to a
    /// caller both are "this template named a placeholder it may not use", and the fix is the same
    /// edit.
    #[error("unknown prompt placeholder: {{{{{token}}}}}")]
    UnknownPlaceholder {
        /// The offending token, without its braces.
        token: String,
    },
    /// [`TemplateError::Unterminated`] and [`TemplateError::MissingRequired`], with the scanner's
    /// own text and byte offset.
    #[error("prompt template does not parse: {0}")]
    Template(TemplateError),
    /// §4.4 step 4: the one budget condition that is an error rather than a trim.
    #[error("prompt budget too small: protected sections need {needed} tokens, target is {target}")]
    BudgetTooSmall {
        /// What the frame and the protected sections cost together.
        needed: i64,
        /// `floor(budget × (1 − reserve))`.
        target: i64,
    },
    /// §4.2's aggregate cap, which refuses rather than dropping a binding (`R-ID-5`).
    #[error("skills exceed max_skill_tokens ({tokens} > {cap})")]
    SkillsExceedCap {
        /// The rendered skills section's estimated tokens.
        tokens: i64,
        /// `app_setting.max_skill_tokens`, as the caller resolved it.
        cap: i64,
    },
    /// Plan D100: the scrubber found residue in one section after masking (`R-SEC-3`).
    ///
    /// Names the section and never the text, which is why the scrub runs per section rather than
    /// over the assembled whole: the section is the fact a maintainer can act on.
    #[error("unmasked {rule} in section `{section}` at `{path}`")]
    Unmasked {
        /// The section's rendered name, or the scalar placeholder's token.
        section: String,
        /// The scrubber's rule name.
        rule: &'static str,
        /// The scrubber's JSON pointer into the wrapped value; `""` is the whole string.
        path: String,
    },
    /// A role's inputs are missing, which is a caller bug rather than a template one.
    #[error("a {role:?} template needs {what}, which the spec does not carry")]
    RoleInputs {
        /// The role the body was parsed against.
        role: TemplateRole,
        /// What was missing.
        what: &'static str,
    },
}

impl From<TemplateError> for AssembleError {
    fn from(error: TemplateError) -> Self {
        match error {
            TemplateError::UnknownPlaceholder { token, .. }
            | TemplateError::WrongRole { token, .. } => Self::UnknownPlaceholder { token },
            other => Self::Template(other),
        }
    }
}

/// The one entry point: `PromptSpec` in, canonical bytes and their audit out (§4.7 `:1385-1398`).
///
/// **Pure by contract** (ANA-5 invariant 2): the same spec and the same scrubber rules produce the
/// same bytes on any box. `text` and `digest_text` are two substitutions of one set of trimmed
/// sections (MOD-33 D263). There is no store handle, no I/O, no clock and no unordered map in the
/// path, and the two inputs whose order a caller could get wrong — the upstream walk and the skill
/// bindings — are re-sorted here rather than trusted, because three backends and two collations
/// produce them.
///
/// `scrubber` is an argument rather than a field of [`PromptSpec`] because `PromptSpec` is
/// `Clone + PartialEq` and `dyn Scrubber` is neither. `MinimalScrubber::new([])` is what a caller
/// with no session secrets passes, and it still fails closed on the prefix rules.
///
/// # Errors
///
/// Every variant of [`AssembleError`], all of them before a session starts and before anything is
/// digested — which is the half of criteria 3 and 10 that matters.
pub fn assemble(
    spec: &PromptSpec,
    scrubber: &dyn Scrubber,
) -> Result<AssembledPrompt, AssembleError> {
    // 1. Parse the pinned body against its role's closed set.
    let parsed = parse(spec.role, &spec.body)?;
    match spec.role {
        TemplateRole::Judge if spec.judge.is_none() => {
            return Err(AssembleError::RoleInputs {
                role: spec.role,
                what: "judge inputs",
            });
        }
        TemplateRole::Handoff if spec.handoff.is_none() => {
            return Err(AssembleError::RoleInputs {
                role: spec.role,
                what: "handoff inputs",
            });
        }
        _ => {}
    }

    // 2. Scrub the **inputs**, once, before anything renders (plan D100, §4.7 step 2).
    let masked = scrubbed_inputs(spec, &parsed, scrubber)?;
    let spec = &masked.spec;
    let upstream = &masked.upstream;
    let skills = &masked.skills;
    let candidates = &masked.candidates;

    // 3. Render every section at full size, from inputs in canonical order (§4.7 rules 2, 4, 6).
    let mut rendered: Vec<(Placeholder, Rendered, i64)> = Vec::new();
    // MOD-26 D13: the persona frame renders first and outside the body's spans, so it is scanned
    // with every section below, protected in the trimmer, and recorded as `sections[1]`.
    for section in render_sections(Placeholder::Persona, spec, upstream, skills, candidates) {
        rendered.push((Placeholder::Persona, section, 1));
    }
    // MOD-163 D14: the memory section renders after the persona and outside the body's spans, so
    // it is scanned with every section below, trimmed by `TrimStep::Memory`, and recorded as
    // `sections[1]`, or `sections[2]` behind a persona (P-9). Phase specs only (blueprint P-5).
    for section in render_sections(Placeholder::Memory, spec, upstream, skills, candidates) {
        rendered.push((Placeholder::Memory, section, 1));
    }
    // MOD-139 M2 D10: the part section renders after the persona and the memory and outside the
    // body's spans, so it is scanned with every section below, protected in the trimmer, and
    // recorded as the next `sections[]` entry. Phase specs only.
    for section in render_sections(Placeholder::Part, spec, upstream, skills, candidates) {
        rendered.push((Placeholder::Part, section, 1));
    }
    // MOD-139 M3 D5: integrate's pre-merge report (protected) and its done parts (trimmable,
    // `TrimStep::Parts`) render after the part and outside the body's spans, in that order, so
    // both are scanned with every section below and recorded as the next `sections[]` entries.
    // Phase specs only; the report only with a repo (blueprint P-10).
    for placeholder in [Placeholder::Premerge, Placeholder::Parts] {
        for section in render_sections(placeholder, spec, upstream, skills, candidates) {
            rendered.push((placeholder, section, 1));
        }
    }
    for placeholder in &parsed.used {
        if !placeholder.is_section() {
            continue;
        }
        let weight = weight_of(&parsed, *placeholder);
        for section in render_sections(*placeholder, spec, upstream, skills, candidates) {
            rendered.push((*placeholder, section, weight));
        }
    }
    // MOD-11 D19, B-7: the `output` trailer renders after every span section and outside the
    // body, so it is scanned with them, protected in the trimmer, and recorded last.
    for section in render_sections(Placeholder::Output, spec, upstream, skills, candidates) {
        rendered.push((Placeholder::Output, section, 1));
    }

    // The fail-closed half of `R-SEC-3`, over the bytes the model will see. Step 2 already masked
    // every input, so this pass masks nothing new — it is the residue *scan*, and it runs on the
    // rendered form because that is where a rule could fire on something an input did not spell.
    // Every trim rung produces a subset of these bytes, so scanning the full render covers the
    // ladder too.
    for (_, section, _) in &mut rendered {
        let name = section.name.render();
        section.content = scrub_text(scrubber, &section.content, &name)?;
        for (_, value) in &mut section.attrs {
            *value = scrub_text(scrubber, value, &name)?;
        }
    }
    // MOD-33 D263/D269: the sent form of the box section, when it carries the hostname. Rendered
    // from the masked spec and put through the same mask-and-scan as every section above, so a
    // known secret masked in the digest form cannot survive in the sent form. The box is protected
    // and never re-rendered by the trimmer, so this is the section the trim keeps, with the
    // hostname line in its sent form.
    let sent_box = if spec.box_hostname && parsed.used.contains(&Placeholder::Box) {
        let mut section = render::box_profile(&spec.box_profile, HostnameLine::Shown);
        let name = section.name.render();
        section.content = scrub_text(scrubber, &section.content, &name)?;
        Some(section)
    } else {
        None
    };
    let scalars = scalar_substitutions(spec);

    // 4. Estimate, 5. refuse, 6. trim — all three inside the trimmer, which owns the arithmetic.
    let est = spec.estimator;
    // MOD-26 B-17: with a persona, the separator between its frame and the body is the frame's.
    let mut frame = masked.literals.concat();
    if spec.persona.is_some() {
        frame.push_str(PERSONA_SEPARATOR);
    }
    // MOD-139 M2 D10: the part's separator is the frame's too; the section is never dropped.
    if part_of(spec).is_some() {
        frame.push_str(PART_SEPARATOR);
    }
    // MOD-139 M3 D5: so is the pre-merge report's, by the same rule (protected, never dropped).
    // The `parts` separator is not: it rides with that section's span (`MEMORY_SEPARATOR`'s rule).
    if premerge_of(spec).is_some() {
        frame.push_str(PREMERGE_SEPARATOR);
    }
    if has_output(spec) {
        frame.push_str(OUTPUT_SEPARATOR);
    }
    let template_tokens = est.estimate(&frame);
    let inputs = Inputs {
        spec,
        upstream,
        candidates,
    };
    let mut trimmer = Trimmer::new(inputs, est, spec.budget.target(), template_tokens, rendered);
    trimmer.refusals()?;
    trimmer.run();
    let trim::Finished {
        sections,
        live,
        kept_excerpts,
        kept_memory,
    } = trimmer.finish();

    // 7. Substitute in span order: the frame's literals, each slot's sections wrapped — once per
    // form. 8. Canonicalise both and digest the digest text. With no hostname rendered the two
    // forms are one string (MOD-33 D263).
    let digest_text = digest::canonical(&substitute(&parsed, &masked.literals, &live, &scalars));
    let text = match &sent_box {
        None => digest_text.clone(),
        Some(sent) => {
            // `sent_box` is `Some` only when the body places `{{box}}`, and `box` is a protected
            // section the trimmer never drops, so `live` must still carry it: otherwise the sent
            // text would silently equal the digest text while `undigested` claims otherwise.
            debug_assert!(
                live.iter()
                    .any(|(_, section)| section.name == SectionName::Box),
                "the box section is protected: a sent box needs a box section in `live` to replace"
            );
            // Swapped by section name, never by searching the text (D263 (b)).
            let sent_live: Vec<(Placeholder, Rendered)> = live
                .iter()
                .map(|(placeholder, section)| {
                    let section = if section.name == SectionName::Box {
                        sent.clone()
                    } else {
                        section.clone()
                    };
                    (*placeholder, section)
                })
                .collect();
            digest::canonical(&substitute(&parsed, &masked.literals, &sent_live, &scalars))
        }
    };
    let digest = digest::sha256_hex(&digest_text);
    // Listed once however many `{{box}}` slots: one sent section feeds them all.
    let undigested = if sent_box.is_some() {
        vec![UndigestedSpan::BoxHostname]
    } else {
        Vec::new()
    };

    // 9. Record. MOD-163 D17: the memory entries that reached the prompt, in render order.
    let memory = memory_of(spec).map(|memory| MemoryAudit {
        shown: memory
            .entries
            .iter()
            .take(kept_memory)
            .map(MemoryShown::of)
            .collect(),
        total: memory.total,
    });
    let mut record = trim::record(
        spec,
        &spec.template,
        template_tokens,
        sections,
        masked.skill_choices.clone(),
        undigested,
        surviving_audit(spec, &kept_excerpts, scrubber)?,
        memory,
        notes(spec),
    );
    record.command_choices.clone_from(&masked.command_choices);
    Ok(AssembledPrompt {
        text,
        digest_text,
        digest,
        sections: record.sections.clone(),
        trim: record,
    })
}

/// ANA-5 §4.4 step 6's residual (MOD-7 milestone 4, D118): the tokens left under the target once
/// everything but the excerpts is assembled — the spec's `step_files` included, so an active
/// matched skill is paid for first (MOD-9 D120). `spec` is assembled with an empty [`ExcerptSet`]
/// and the answer is `(trim.target - trim.estimated_after).max(0)`, the budget §4.5's selection may
/// spend. The excerpt section's framing is not in it; an overshoot is §4.4's to trim, and excerpt
/// files are what it drops first.
///
/// # Errors
///
/// Whatever [`assemble`] refuses the excerpt-less spec with, unchanged: the caller skips the pass,
/// because the real assembly will refuse the same way.
pub fn excerpt_residual(spec: &PromptSpec, scrubber: &dyn Scrubber) -> Result<i64, AssembleError> {
    let bare = PromptSpec {
        excerpts: ExcerptSet::default(),
        ..spec.clone()
    };
    let assembled = assemble(&bare, scrubber)?;
    Ok((assembled.trim.target - assembled.trim.estimated_after).max(0))
}

/// §4.7 step 7: walk the frame's spans once, in source order, and put each one's bytes in.
///
/// `literals` is the frame's literal spans, already LF-normalised and masked, in the same order the
/// spans appear — so the iterator and the walk stay in step and the estimate at step 4 was over the
/// very strings this substitutes (H-1) — except the box section's hostname value, which the
/// estimate measured as the stand-in and the sent substitution carries as the hostname (MOD-33
/// D265). `assemble` calls this twice, once per form.
fn substitute(
    parsed: &ParsedTemplate,
    literals: &[String],
    live: &[(Placeholder, Rendered)],
    scalars: &BTreeMap<Placeholder, String>,
) -> String {
    let mut blocks: BTreeMap<Placeholder, Vec<String>> = BTreeMap::new();
    for (placeholder, section) in live {
        blocks
            .entry(*placeholder)
            .or_default()
            .push(render::wrap(section));
    }
    let mut text = String::new();
    // MOD-26 D13: the persona frame, then one blank line, ahead of every span. `live` carries it
    // only when the spec does, so a persona-less prompt is byte-identical (I-7).
    if let Some(frame) = blocks.get(&Placeholder::Persona) {
        text.push_str(&frame.join("\n\n"));
        text.push_str(PERSONA_SEPARATOR);
    }
    // MOD-163 D14: the memory section, then its own blank line. `live` carries it only when the
    // memory section survived the trim, so a memory-less prompt is byte-identical (I-7).
    if let Some(memory) = blocks.get(&Placeholder::Memory) {
        text.push_str(&memory.join("\n\n"));
        text.push_str(MEMORY_SEPARATOR);
    }
    // MOD-139 M2 D10: the part section, then one blank line. `live` carries it only for a phase
    // spec with a part, so every other prompt is byte-identical.
    if let Some(part) = blocks.get(&Placeholder::Part) {
        text.push_str(&part.join("\n\n"));
        text.push_str(PART_SEPARATOR);
    }
    // MOD-139 M3 D5: the pre-merge report, then the done parts, each then one blank line. `live`
    // carries the report only for a phase spec with a repo and the parts only while they survived
    // the trim, so every other prompt is byte-identical.
    if let Some(premerge) = blocks.get(&Placeholder::Premerge) {
        text.push_str(&premerge.join("\n\n"));
        text.push_str(PREMERGE_SEPARATOR);
    }
    if let Some(parts) = blocks.get(&Placeholder::Parts) {
        text.push_str(&parts.join("\n\n"));
        text.push_str(PARTS_SEPARATOR);
    }
    let mut literal = literals.iter();
    for span in &parsed.spans {
        match span {
            Span::Literal(_) => text.push_str(literal.next().map_or("", String::as_str)),
            Span::Slot(placeholder) if placeholder.is_section() => {
                if let Some(rendered) = blocks.get(placeholder) {
                    // A blank line between two sections under one placeholder: `{{documents}}`
                    // stands for a list of blocks, and §4.7 step 5 collapses any run this leaves.
                    text.push_str(&rendered.join("\n\n"));
                }
            }
            Span::Slot(placeholder) => {
                if let Some(scalar) = scalars.get(placeholder) {
                    text.push_str(scalar);
                }
            }
        }
    }
    // MOD-11 D19, B-7: one blank line, then the `output` trailer, after every span. `live` carries
    // it only when the spec sets `document_tool`, so every other prompt is byte-identical.
    if let Some(trailer) = blocks.get(&Placeholder::Output) {
        text.push_str(OUTPUT_SEPARATOR);
        text.push_str(&trailer.join("\n\n"));
    }
    text
}

/// MOD-163 blueprint P-5: the memory a spec renders — its own, for a phase spec, and none for a
/// judge or handoff, whose trim orders have no memory step.
fn memory_of(spec: &PromptSpec) -> Option<&SnapshotMemory> {
    spec.memory
        .as_ref()
        .filter(|_| matches!(spec.role, TemplateRole::Phase))
}

/// MOD-139 M2 D10: the part a spec renders — its own, for a phase spec, and none for a judge or
/// handoff (memory's rule, blueprint P-5).
fn part_of(spec: &PromptSpec) -> Option<&PartBlock> {
    spec.part
        .as_ref()
        .filter(|_| matches!(spec.role, TemplateRole::Phase))
}

/// MOD-139 M3 D5 (blueprint P-10): the pre-merge report a spec renders — its own, for a phase
/// spec whose report names at least one repo, and none otherwise (memory's rule).
fn premerge_of(spec: &PromptSpec) -> Option<&PremergeReport> {
    spec.premerge
        .as_ref()
        .filter(|report| matches!(spec.role, TemplateRole::Phase) && !report.repos.is_empty())
}

/// MOD-139 M3 D5: the done parts a spec renders — its own, for a phase spec that carries any, and
/// none otherwise (memory's rule).
fn parts_of(spec: &PromptSpec) -> Option<&[IntegratePart]> {
    Some(spec.parts.as_slice())
        .filter(|parts| matches!(spec.role, TemplateRole::Phase) && !parts.is_empty())
}

/// Whether `spec` renders the `output` trailer: the tool is on and there is a kind to name.
fn has_output(spec: &PromptSpec) -> bool {
    spec.document_tool
        && spec
            .output_kind
            .as_deref()
            .is_some_and(|kind| !kind.is_empty())
}

/// How many times the body places this placeholder. Duplicates are legal (§4.1) and each
/// occurrence substitutes, so a section placed twice costs its tokens twice (`:404-405`).
fn weight_of(parsed: &ParsedTemplate, placeholder: Placeholder) -> i64 {
    let uses = parsed
        .spans
        .iter()
        .filter(|span| matches!(span, Span::Slot(slot) if *slot == placeholder))
        .count();
    i64::try_from(uses).unwrap_or(1).max(1)
}

/// The judge's candidates in the order **this** call renders them (§4.7 rule 6).
///
/// Sorted by `fanout_index`, and reversed only for the second judge call — which is a different
/// prompt with a different digest by design, and is how ANA-2 tests a judge for order bias.
fn judge_candidates(spec: &PromptSpec) -> Vec<JudgeCandidate> {
    let Some(judge) = &spec.judge else {
        return Vec::new();
    };
    let mut candidates = judge.candidates.clone();
    candidates.sort_by_key(|candidate| candidate.fanout_index);
    if judge.reverse {
        candidates.reverse();
    }
    candidates
}

/// Every section one placeholder stands for, in the order it renders them.
///
/// A placeholder with no data renders nothing and gets no `sections[]` entry (§4.2 `:566-569`);
/// `item` is the exception named there, because "this item has no body" is information.
fn render_sections(
    placeholder: Placeholder,
    spec: &PromptSpec,
    upstream: &[UpstreamEntry],
    skills: &[BoundSkill],
    candidates: &[JudgeCandidate],
) -> Vec<Rendered> {
    match placeholder {
        Placeholder::Item => vec![render::item(spec)],
        Placeholder::Documents => spec.documents.iter().map(render::document).collect(),
        Placeholder::Upstream => render::upstream(upstream, &[]).into_iter().collect(),
        // MOD-33 D263: the pipeline's box is the **digest form**; `assemble` renders the sent
        // form after the trim.
        Placeholder::Box => vec![render::box_profile(
            &spec.box_profile,
            if spec.box_hostname {
                HostnameLine::StandIn
            } else {
                HostnameLine::Omitted
            },
        )],
        Placeholder::Skills => render::skills(skills).into_iter().collect(),
        Placeholder::Commands => render::commands(&spec.commands).into_iter().collect(),
        Placeholder::Excerpts => render::excerpts(&spec.excerpts.files).into_iter().collect(),
        Placeholder::VerifyFailure => spec
            .verify_failure
            .iter()
            .map(render::verify_failure)
            .collect(),
        Placeholder::PreviousDiff => spec
            .previous_diff
            .iter()
            .map(|diff| render::diff(SectionName::PreviousDiff, diff, false))
            .collect(),
        Placeholder::CommandQueue => {
            if spec.command_queue {
                vec![render::command_queue()]
            } else {
                Vec::new()
            }
        }
        Placeholder::Task => spec
            .judge
            .iter()
            .map(|judge| render::judge_task(&judge.task))
            .collect(),
        Placeholder::Candidates => candidates
            .iter()
            .map(|candidate| render::judge_candidate(candidate, false))
            .collect(),
        Placeholder::StepSummary => spec
            .handoff
            .iter()
            .map(|handoff| render::step_summary(&handoff.step_summary))
            .collect(),
        Placeholder::DiffSoFar => spec
            .handoff
            .iter()
            .filter_map(|handoff| handoff.diff_so_far.as_ref())
            .map(|diff| render::diff(SectionName::DiffSoFar, diff, false))
            .collect(),
        Placeholder::FailureReason => spec
            .handoff
            .iter()
            .map(|handoff| render::failure_reason(&handoff.failure_reason))
            .collect(),
        Placeholder::Persona => spec.persona.iter().map(render::persona).collect(),
        Placeholder::Memory => memory_of(spec)
            .and_then(|memory| render::memory(memory, memory.entries.len()))
            .into_iter()
            .collect(),
        Placeholder::Part => part_of(spec).map(render::part).into_iter().collect(),
        Placeholder::Premerge => premerge_of(spec)
            .and_then(render::premerge)
            .into_iter()
            .collect(),
        // Every part in full; the trimmer re-renders through `render::parts` with its states.
        Placeholder::Parts => parts_of(spec)
            .and_then(|parts| render::parts(parts, &[]))
            .into_iter()
            .collect(),
        Placeholder::Output => {
            if has_output(spec) {
                spec.output_kind
                    .as_deref()
                    .map(render::output)
                    .into_iter()
                    .collect()
            } else {
                Vec::new()
            }
        }
        Placeholder::ItemKey
        | Placeholder::ItemTitle
        | Placeholder::ItemKind
        | Placeholder::Phase
        | Placeholder::OutputKind
        | Placeholder::Attempt => Vec::new(),
    }
}

/// The six scalars of §4.1 `:362`, substituted directly rather than as sections.
///
/// `item_title` is collapsed and truncated by [`render::one_line_title`] rather than
/// attribute-escaped: a scalar lands in a line of the frame, so a title carrying a newline would
/// break the frame's own structure, while `&amp;` in running prose would be an escape for a syntax
/// that is not there.
///
/// Takes no scrubber: `spec` is already [`scrubbed_inputs`]'s output, so the collapse and the
/// truncation here run on masked text rather than on a secret (review finding M-2).
fn scalar_substitutions(spec: &PromptSpec) -> BTreeMap<Placeholder, String> {
    BTreeMap::from([
        (Placeholder::ItemKey, spec.item_key.clone()),
        (
            Placeholder::ItemTitle,
            render::one_line_title(&spec.item_title),
        ),
        (Placeholder::ItemKind, spec.item_kind.clone()),
        (Placeholder::Phase, spec.phase.clone()),
        (
            Placeholder::OutputKind,
            spec.output_kind.clone().unwrap_or_default(),
        ),
        (Placeholder::Attempt, spec.attempt.to_string()),
    ])
}

/// Every digested input, masked **once**, before the first render (review finding C-1).
///
/// D100 put the scrub between the render and the estimate, which was right for the bytes that got
/// rendered once and wrong for every byte the trim ladder re-renders: each rung replaced a
/// section's content with `render::*` over [`PromptSpec`], so a secret masked at step 2 came back at
/// step 6 — a `stat_only` diff, a stubbed upstream row, a tail-cut verification block and a
/// surviving excerpt were all rendered from the caller's structs. `surviving_audit` then hashed the
/// masked block while the prompt carried the raw one, so the record and the text disagreed.
///
/// Masking the **inputs** dissolves the class rather than patching the five rungs: the first render
/// and every re-render read the same masked data, and a rung added later inherits the property
/// without knowing it exists. It also fixes the ordering M-2 named — `render::attr` escapes `&` and
/// `"`, and `render::title_attr` cuts at 120 bytes, so a scrub that ran *after* them missed a secret
/// containing either byte and shipped the head of one longer than the cut. Here the mask is first
/// and the escape and the cut operate on `[REDACTED]`.
///
/// Every string is reported under the section that would render it, so [`AssembleError::Unmasked`]
/// still names a fact a maintainer can act on and never the text. The scalars keep their
/// placeholder tokens (`item_key`, `phase`, …) because that is the name a caller fixes them by.
///
/// # Errors
///
/// [`AssembleError::Unmasked`] for the first string the scrubber could not mask.
fn scrubbed_inputs(
    spec: &PromptSpec,
    parsed: &ParsedTemplate,
    scrubber: &dyn Scrubber,
) -> Result<ScrubbedInputs, AssembleError> {
    let mut spec = spec.clone();

    for (value, section) in [
        (&mut spec.item_key, Placeholder::ItemKey.token()),
        (&mut spec.item_title, Placeholder::ItemTitle.token()),
        (&mut spec.item_kind, Placeholder::ItemKind.token()),
        (&mut spec.phase, Placeholder::Phase.token()),
    ] {
        mask(scrubber, value, section)?;
    }
    if let Some(output_kind) = &mut spec.output_kind {
        mask(scrubber, output_kind, Placeholder::OutputKind.token())?;
    }
    mask(scrubber, &mut spec.item_body, &SectionName::Item.render())?;

    for document in &mut spec.documents {
        mask_document(scrubber, document)?;
    }

    let upstream_name = SectionName::Upstream.render();
    for entry in &mut spec.upstream {
        mask(scrubber, &mut entry.qualified_key, &upstream_name)?;
        mask(scrubber, &mut entry.title, &upstream_name)?;
        if let Some(summary) = &mut entry.summary {
            mask(scrubber, summary, &upstream_name)?;
        }
    }

    // `box` and `skills` are protected and never re-rendered by the trimmer; `assemble` re-renders
    // the box once more after the trim, in its sent form, from these same masked inputs (MOD-33
    // D263). They are masked here rather than in two places. The hostname is masked only when it is
    // sent — the switch is on **and** the body places `{{box}}`, the same condition `assemble`
    // renders the sent box under: a value the model never sees must not refuse a prompt (D269).
    let box_name = SectionName::Box.render();
    let shown = spec.box_hostname && parsed.used.contains(&Placeholder::Box);
    let profile = &mut spec.box_profile;
    if shown {
        mask(scrubber, &mut profile.hostname, &box_name)?;
    }
    for value in [
        &mut profile.os_version,
        &mut profile.arch,
        &mut profile.cpu,
        &mut profile.htui_version,
        &mut profile.quirks,
    ] {
        mask(scrubber, value, &box_name)?;
    }
    for (name, version) in &mut profile.tools {
        mask(scrubber, name, &box_name)?;
        mask(scrubber, version, &box_name)?;
    }

    let skills_name = SectionName::Skills.render();
    for skill in &mut spec.skills {
        mask(scrubber, &mut skill.name, &skills_name)?;
        mask(scrubber, &mut skill.body, &skills_name)?;
    }

    // MOD-127 M3 D9: when the body places the section, every command's name and body is scrubbed,
    // as skills' are, `off` ones included, so an unmaskable `off` body still refuses the prompt.
    // A body that places no `{{commands}}` shows none, so none can refuse it. The record's names
    // are scrubbed again, whole, by `TrimRecord::to_value`.
    if parsed.used.contains(&Placeholder::Commands) {
        let commands_name = SectionName::Commands.render();
        for command in &mut spec.commands {
            mask(scrubber, &mut command.name, &commands_name)?;
            mask(scrubber, &mut command.body, &commands_name)?;
        }
    }

    if let Some(persona) = &mut spec.persona {
        let persona_name = SectionName::Persona.render();
        mask(scrubber, &mut persona.name, &persona_name)?;
        mask(scrubber, &mut persona.body, &persona_name)?;
    }

    // MOD-163 D15: subjects and bodies, under the section that renders them, and only for a phase
    // spec — a judge or handoff never shows its memory, so it must not be refused over it (P-5).
    if matches!(spec.role, TemplateRole::Phase)
        && let Some(memory) = &mut spec.memory
    {
        let memory_name = SectionName::Memory.render();
        for entry in &mut memory.entries {
            mask(scrubber, &mut entry.subject, &memory_name)?;
            mask(scrubber, &mut entry.body, &memory_name)?;
        }
    }

    // MOD-139 M2 D10 (blueprint P-13): every byte the part section renders, under its name, and
    // only for a phase spec — a judge or handoff never shows a part (memory's rule).
    if matches!(spec.role, TemplateRole::Phase)
        && let Some(part) = &mut spec.part
    {
        let part_name = SectionName::Part.render();
        mask(scrubber, &mut part.key, &part_name)?;
        mask(scrubber, &mut part.title, &part_name)?;
        mask(scrubber, &mut part.brief, &part_name)?;
        for path in &mut part.owned_paths {
            mask(scrubber, path, &part_name)?;
        }
        if let Some(acceptance) = &mut part.acceptance {
            mask(scrubber, acceptance, &part_name)?;
        }
    }

    // MOD-139 M3 D5: every byte the two integrate sections render, under the name of the one that
    // renders it, and only for a phase spec — a judge or handoff never shows either (memory's
    // rule). The part's step id is never rendered (blueprint P-9), so it is not masked.
    if matches!(spec.role, TemplateRole::Phase) {
        if let Some(report) = &mut spec.premerge {
            mask_premerge(scrubber, report)?;
        }
        let parts_name = SectionName::Parts.render();
        for part in &mut spec.parts {
            mask(scrubber, &mut part.key, &parts_name)?;
            mask(scrubber, &mut part.title, &parts_name)?;
            for (repo, tip) in &mut part.tips {
                mask(scrubber, repo, &parts_name)?;
                mask(scrubber, tip, &parts_name)?;
            }
            if let Some(diff) = &mut part.diff {
                mask_diff(scrubber, diff, &parts_name)?;
            }
            if let Some(body) = &mut part.body {
                mask(scrubber, body, &parts_name)?;
            }
        }
    }

    let excerpts_name = SectionName::Excerpts.render();
    for file in &mut spec.excerpts.files {
        mask(scrubber, &mut file.repo, &excerpts_name)?;
        mask(scrubber, &mut file.path, &excerpts_name)?;
        mask(scrubber, &mut file.content, &excerpts_name)?;
        if let Some(provider) = &mut file.provider {
            mask(scrubber, provider, &excerpts_name)?;
        }
    }

    if let Some(failure) = &mut spec.verify_failure {
        mask(
            scrubber,
            &mut failure.output,
            &SectionName::VerifyFailure.render(),
        )?;
    }
    if let Some(diff) = &mut spec.previous_diff {
        mask_diff(scrubber, diff, &SectionName::PreviousDiff.render())?;
    }

    if let Some(judge) = &mut spec.judge {
        mask(scrubber, &mut judge.task, &SectionName::JudgeTask.render())?;
        for candidate in &mut judge.candidates {
            let name = SectionName::JudgeCandidate(candidate.fanout_index).render();
            if let Some(document) = &mut candidate.document {
                mask(scrubber, &mut document.kind, &name)?;
                mask(scrubber, &mut document.body, &name)?;
            }
            if let Some(diff) = &mut candidate.diff {
                mask_diff(scrubber, diff, &name)?;
            }
            if let Some(tail) = &mut candidate.verification_tail {
                mask(scrubber, tail, &name)?;
            }
        }
    }

    if let Some(handoff) = &mut spec.handoff {
        let summary_name = SectionName::StepSummary.render();
        let summary = &mut handoff.step_summary;
        for (kind, _) in &mut summary.tool_calls {
            mask(scrubber, kind, &summary_name)?;
        }
        for path in &mut summary.files_edited {
            mask(scrubber, path, &summary_name)?;
        }
        for error in &mut summary.errors {
            mask(scrubber, error, &summary_name)?;
        }
        mask(scrubber, &mut summary.last_assistant_tail, &summary_name)?;
        if let Some(diff) = &mut handoff.diff_so_far {
            mask_diff(scrubber, diff, &SectionName::DiffSoFar.render())?;
        }
        mask(
            scrubber,
            &mut handoff.failure_reason,
            &SectionName::FailureReason.render(),
        )?;
    }

    // The frame's literals, LF-normalised per span and masked (H-1). One `Vec` in span order, so
    // the estimate and the substitution are over the same strings and cannot drift.
    let mut literals = Vec::new();
    for span in &parsed.spans {
        if let Span::Literal(text) = span {
            let mut normalised = render::normalise_newlines(text);
            mask(scrubber, &mut normalised, &SectionName::Template.render())?;
            literals.push(normalised);
        }
    }

    let mut upstream = spec.upstream.clone();
    UpstreamEntry::sort_canonical(&mut upstream);
    // MOD-9 D43: collapse the candidates, then decide them. Only the active ones render, are
    // estimated and meet the cap; every candidate is recorded.
    let placed = parsed.used.contains(&Placeholder::Skills);
    let (skills, mut skill_choices) = select(
        BoundSkill::collapse(spec.skills.clone()),
        placed,
        &spec.step_files,
    );
    // MOD-9 D117: the matched path is recorded, never rendered; masked as the names are.
    for choice in &mut skill_choices {
        if let Some(path) = &mut choice.path {
            mask(scrubber, path, &skills_name)?;
        }
    }
    let command_choices = command_choices(
        &mut spec.commands,
        parsed.used.contains(&Placeholder::Commands),
    );
    let candidates = judge_candidates(&spec);
    Ok(ScrubbedInputs {
        spec,
        upstream,
        skills,
        skill_choices,
        command_choices,
        candidates,
        literals,
    })
}

/// MOD-127 M3 D10: sorts `commands` into render order (name bytes, then id) and records each:
/// `rendered` when the body places `{{commands}}` and the command is active, else `off`, else
/// `not_placed`. A judge or handoff body never places it. Sorted in place, so the section renders
/// in the order the record lists.
fn command_choices(commands: &mut [FrozenCommand], placed: bool) -> Vec<CommandChoice> {
    commands.sort_by(|a, b| {
        a.name
            .as_bytes()
            .cmp(b.name.as_bytes())
            .then_with(|| a.id.as_uuid().cmp(&b.id.as_uuid()))
    });
    commands
        .iter()
        .map(|command| CommandChoice {
            command: command.id,
            name: command.name.clone(),
            level: command.level,
            activation: if command.active {
                Activation::Always
            } else {
                Activation::Off
            },
            active: command.active,
            outcome: if !placed {
                CommandOutcome::Skipped(SkipReason::NotPlaced)
            } else if command.active {
                CommandOutcome::Rendered
            } else {
                CommandOutcome::Skipped(SkipReason::Off)
            },
        })
        .collect()
}

/// [`scrubbed_inputs`]'s output: a masked [`PromptSpec`] and the three orderings derived from it.
struct ScrubbedInputs {
    /// The spec with every digested string masked in place.
    spec: PromptSpec,
    /// `spec.upstream` in §4.7 rule 2's canonical order.
    upstream: Vec<UpstreamEntry>,
    /// The **active** candidates: `spec.skills` collapsed into `R-SKL-2`'s resolution and
    /// selected (MOD-9 D43). Only these render, are estimated and meet `max_skill_tokens`.
    skills: Vec<BoundSkill>,
    /// Every candidate's choice, in collapse order, for `trim_record.skill_choices`.
    skill_choices: Vec<SkillChoice>,
    /// MOD-127 M3 D10: every command's choice, by name bytes, for `trim_record.command_choices`.
    command_choices: Vec<CommandChoice>,
    /// The judge's candidates in the order **this** call renders them (§4.7 rule 6).
    candidates: Vec<JudgeCandidate>,
    /// The frame's literal spans, LF-normalised and masked, in span order.
    literals: Vec<String>,
}

/// Drops every excerpt the scrubber cannot mask (MOD-7 milestone 4, plan OQ-30 default, D119),
/// with a note per file, so one secret-shaped file never refuses the whole prompt.
///
/// It checks the four strings [`assemble`] masks for an excerpt (`repo`, `path`, `content`, and
/// `provider` when there is one), in that order, so every file kept here is one `assemble` will not
/// refuse over. The note names the rule and never the content. `trim_record.notes` is now scrubbed
/// whole before the write ([`TrimRecord::to_value`], MOD-32), so a masked value can no longer leak
/// through a note. The rule below is kept anyway, on the ground that survives: it is the
/// **clearer** sentence, not the safer one. A note that named a masked repo would read ``a file in
/// repo `[REDACTED]` dropped`` — an assertion about a value no reader can resolve — where the
/// convention gives ``a file dropped; the scrubber refused it``. So a note here names a repo or
/// path only when the scrubber returns it unchanged, neither refused nor masked.
/// `repo:path` is named only when both are unchanged, the repo alone when only it is:
/// - ``excerpt: `repo:path` dropped; the scrubber refused it (rule `…`)`` (content or provider,
///   repo and path unchanged);
/// - ``excerpt: a file in repo `repo` dropped; the scrubber refused it (rule `…`)`` (content or
///   provider, repo unchanged, path masked);
/// - ``excerpt: a file in repo `repo` dropped; the scrubber refused its path (rule `…`)`` (path
///   refused, repo unchanged);
/// - ``excerpt: a file dropped; the scrubber refused it (rule `…`)`` or ``… refused its path
///   (rule `…`)`` (the repo masked);
/// - ``excerpt: a file dropped; the scrubber refused its repo slug (rule `…`)``.
///
/// `audit` is left as it is: `selected` still counts a dropped file, and `assemble` rebuilds
/// `audit.files` from the survivors (`ExcerptAudit`'s documented asymmetry). Survivors keep their
/// ranks, so "the highest rank number is the worst file" still holds.
pub fn drop_unmaskable_excerpts(set: &mut ExcerptSet, scrubber: &dyn Scrubber) {
    let mut kept = Vec::with_capacity(set.files.len());
    for file in core::mem::take(&mut set.files) {
        let note = if let Some(rule) = refused_rule(scrubber, &file.repo) {
            format!("excerpt: a file dropped; the scrubber refused its repo slug (rule `{rule}`)")
        } else if let Some(rule) = refused_rule(scrubber, &file.path) {
            if scrubs_unchanged(scrubber, &file.repo) {
                format!(
                    "excerpt: a file in repo `{}` dropped; the scrubber refused its path (rule \
                     `{rule}`)",
                    file.repo
                )
            } else {
                format!("excerpt: a file dropped; the scrubber refused its path (rule `{rule}`)")
            }
        } else if let Some(rule) = refused_rule(scrubber, &file.content).or_else(|| {
            file.provider
                .as_deref()
                .and_then(|provider| refused_rule(scrubber, provider))
        }) {
            match (
                scrubs_unchanged(scrubber, &file.repo),
                scrubs_unchanged(scrubber, &file.path),
            ) {
                (true, true) => format!(
                    "excerpt: `{}:{}` dropped; the scrubber refused it (rule `{rule}`)",
                    file.repo, file.path
                ),
                (true, false) => format!(
                    "excerpt: a file in repo `{}` dropped; the scrubber refused it (rule \
                     `{rule}`)",
                    file.repo
                ),
                (false, _) => {
                    format!("excerpt: a file dropped; the scrubber refused it (rule `{rule}`)")
                }
            }
        } else {
            kept.push(file);
            continue;
        };
        set.notes.push(note);
    }
    set.files = kept;
}

/// MOD-9 D116: withholds from `glob` matching every file whose repo slug, path or joined
/// `repo:path` the scrubber refuses (`refused_rule`), so a refused path can never be the recorded
/// match — `assemble` masks it joined (D117), and the record is scrubbed fail-closed
/// (`TrimRecord::to_value`). Count only — the note names no repo and no
/// path, stricter than `drop_unmaskable_excerpts`. `None` when nothing was withheld.
#[must_use]
pub fn drop_unmaskable_files(files: &mut StepFiles, scrubber: &dyn Scrubber) -> Option<String> {
    let mut withheld = 0usize;
    // MOD-9 D116: a repo slug is scrubbed once, not once per path under it.
    let mut slugs: BTreeMap<String, bool> = BTreeMap::new();
    files.retain(|repo, path| {
        let repo_refused = if let Some(refused) = slugs.get(repo) {
            *refused
        } else {
            let refused = refused_rule(scrubber, repo).is_some();
            slugs.insert(repo.to_owned(), refused);
            refused
        };
        // MOD-9 D117: `assemble` masks the recorded match as the joined `repo:path`, and a secret
        // can span the `:`, so the join is checked as well as its halves.
        let refused = repo_refused
            || refused_rule(scrubber, path).is_some()
            || refused_rule(scrubber, &format!("{repo}:{path}")).is_some();
        withheld += usize::from(refused);
        !refused
    });
    (withheld > 0).then(|| {
        format!("skills: {withheld} path(s) withheld from glob matching; the scrubber refused them")
    })
}

/// What [`withhold_unmaskable_notes`] puts in place of a note it withholds.
const WITHHELD_NOTE: &str =
    "excerpt: a note was withheld; it named a string the scrubber masks or refuses";

/// Replaces every note the scrubber would change — refuse or mask — with one fixed line, so a
/// `repo:path` a pass's note names straight from the filesystem never reaches `trim_record.notes`
/// in plain text (MOD-7 milestone 4, P-2, D129).
///
/// The record-wide pass ([`TrimRecord::to_value`], MOD-32) now scrubs `trim_record.notes` whole
/// before the write, and the preview shows it. So this function is no longer load-bearing for
/// safety — it is kept as a second line of defence, and for the reason the sibling at
/// [`drop_unmaskable_excerpts`] gives: a withheld note reads as a withheld note, where a masked
/// one would read "a file in repo `[REDACTED]` dropped", which names a value no reader can
/// resolve. [`excerpt::select`]'s own notes name a listed or read path as the reader returned it —
/// one over `max_file_bytes`, one that could not be read, one declared but excluded, one not
/// repo-relative — and a note is kept only when the scrubber returns it unchanged, the same test
/// [`drop_unmaskable_excerpts`] applies before naming a repo or path; the replacement keeps the
/// note's place and names nothing. A caller runs this on the pass's notes **before**
/// [`drop_unmaskable_excerpts`] appends its own, which are already built to be safe.
pub fn withhold_unmaskable_notes(notes: &mut [String], scrubber: &dyn Scrubber) {
    for note in notes {
        if !scrubs_unchanged(scrubber, note) {
            WITHHELD_NOTE.clone_into(note);
        }
    }
}

/// The rule [`scrub_text`] refuses `value` under, as [`assemble`] would probe it for the excerpt
/// section; `None` when it masks cleanly.
fn refused_rule(scrubber: &dyn Scrubber, value: &str) -> Option<&'static str> {
    match scrub_text(scrubber, value, &SectionName::Excerpts.render()) {
        Err(AssembleError::Unmasked { rule, .. }) => Some(rule),
        Ok(_) | Err(_) => None,
    }
}

/// Whether [`scrub_text`] returns `value` unchanged under the excerpt section's name — neither
/// refused nor masked — so a persisted note may name it.
fn scrubs_unchanged(scrubber: &dyn Scrubber, value: &str) -> bool {
    matches!(
        scrub_text(scrubber, value, &SectionName::Excerpts.render()),
        Ok(masked) if masked == value
    )
}

/// Masks one string in place under `section`'s name.
fn mask(scrubber: &dyn Scrubber, value: &mut String, section: &str) -> Result<(), AssembleError> {
    *value = scrub_text(scrubber, value, section)?;
    Ok(())
}

/// Masks a document's `kind` — which is half its section name — and then its body under that name.
fn mask_document(
    scrubber: &dyn Scrubber,
    document: &mut InputDocument,
) -> Result<(), AssembleError> {
    // The bare vocabulary word, because the payload of the name is the very field being masked and
    // an `Unmasked` that spelled it would put the secret in the error.
    mask(scrubber, &mut document.kind, "documents")?;
    let name = SectionName::Documents(document.kind.clone()).render();
    mask(scrubber, &mut document.body, &name)
}

/// MOD-139 M3 D5: masks every string the `premerge` section renders — each repo's name and head,
/// each part's key, tip, merge commit and conflicted paths — under the section's name.
fn mask_premerge(
    scrubber: &dyn Scrubber,
    report: &mut PremergeReport,
) -> Result<(), AssembleError> {
    let name = SectionName::Premerge.render();
    for repo in &mut report.repos {
        mask(scrubber, &mut repo.name, &name)?;
        mask(scrubber, &mut repo.head, &name)?;
        for part in &mut repo.parts {
            mask(scrubber, &mut part.key, &name)?;
            if let Some(tip) = &mut part.tip {
                mask(scrubber, tip, &name)?;
            }
            match &mut part.merge {
                PartMerge::Merged { commit } => mask(scrubber, commit, &name)?,
                PartMerge::Conflicted { paths } => {
                    for path in paths {
                        mask(scrubber, path, &name)?;
                    }
                }
                PartMerge::Contained | PartMerge::NoCommits | PartMerge::NotAttempted => {}
            }
        }
    }
    Ok(())
}

/// Masks a diff's three strings: the `range` attribute, the stat and the unified body.
fn mask_diff(
    scrubber: &dyn Scrubber,
    diff: &mut DiffBlock,
    section: &str,
) -> Result<(), AssembleError> {
    mask(scrubber, &mut diff.range, section)?;
    mask(scrubber, &mut diff.stat, section)?;
    mask(scrubber, &mut diff.diff, section)
}

/// Plan D100's two lines: wrap the content in a `Value::String`, scrub it, unwrap it.
///
/// No trait change and no second scrubber, so `R-SEC-3` keeps one fail-closed implementation and
/// MOD-10 still has exactly one surface to replace.
fn scrub_text(
    scrubber: &dyn Scrubber,
    content: &str,
    section: &str,
) -> Result<String, AssembleError> {
    scrub_string(scrubber, content).map_err(|unmasked| AssembleError::Unmasked {
        section: section.to_owned(),
        rule: unmasked.rule,
        path: unmasked.path,
    })
}

/// One string, wrapped, scrubbed and unwrapped (plan D100's two lines); the scrubber's own refusal.
///
/// The one wrap/scrub/unwrap: [`scrub_text`] and [`scrub_section`] differ only in how they name a
/// refusal.
fn scrub_string(scrubber: &dyn Scrubber, content: &str) -> Result<String, crate::scrub::Unmasked> {
    let mut value = Value::String(content.to_owned());
    scrubber.scrub(&mut value)?;
    Ok(match value {
        Value::String(masked) => masked,
        // `mask_value` rewrites a string leaf in place and cannot change its type; this arm exists
        // so a future scrubber that did would lose the content loudly rather than silently.
        other => other.to_string(),
    })
}

/// MOD-55 P2: `content` masked for **sending**, under `section`'s name, or the refusal naming the
/// section and the rule and never the text (`R-ID-7`, `R-SEC-3`). The one public string scrub.
///
/// # Errors
///
/// [`SectionRefused`] when something credential-shaped survives masking.
pub fn scrub_section(
    scrubber: &dyn Scrubber,
    content: &str,
    section: &'static str,
) -> Result<String, SectionRefused> {
    scrub_string(scrubber, content).map_err(|unmasked| SectionRefused {
        section,
        rule: unmasked.rule,
    })
}

/// MOD-55 P2: a section that still matched a credential rule after masking. Its `Display` and
/// `Debug` are part of the security contract: a section name and a rule name, never the text,
/// never the pointer (a lone string's pointer is always `""`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the {section} matches the {rule} rule")]
pub struct SectionRefused {
    /// `"name"`, `"body"` or `"request"` for a help prompt; `"prompt"`, `"follow-up"`, `"opening"`
    /// (a promoted step's) or `"handoff"` (a failed resume's fallback) for a chat (MOD-86 D9).
    pub section: &'static str,
    /// The scrubber's rule name, e.g. `"github_token"`.
    pub rule: &'static str,
}

/// §4.5's audit with `files[]` **rebuilt** from what survived the trim (§5.1 `:1536-1538`).
///
/// `selected` and `files` are deliberately allowed to disagree: `selected` is what the ranker chose
/// and paid for, `files` is what reached the model. A dropped section therefore leaves `selected:
/// 3` beside an empty `files`, and a reader can see the difference.
///
/// `files[]` is in **`(repo, path)` byte order**, which is the order [`render::excerpts`] emits the
/// blocks in (§4.7 rule 5) and not the ranker's. The two disagree whenever rank order is not path
/// order, and a reader lining the record up against the prompt then reads row 1 against block 2
/// (review finding L-4). `rank` is still on every row, so nothing is lost by not ordering on it.
///
/// Rebuilt rather than narrowed, which closes plan **F-39**. T65 retained the ranker's own
/// [`FileRecord`](excerpt::FileRecord)s because `render::file_block` was private, so the recorded
/// `sha256` was whatever the ranker had put there. §4.5 `:1136-1137` defines it over the excerpt's
/// **rendered** bytes, and those are the bytes after the scrub (plan D100) — so each surviving
/// block is rendered and hashed. A record whose digest described the pre-scrub rendering would name
/// a string nobody was sent.
///
/// `spec` here is [`scrubbed_inputs`]'s output, so the blocks are already over masked bytes; the
/// `scrub_text` call is the same idempotent residue check the sections get, kept so a future
/// scrubber that is not substring-stable fails loudly instead of recording a wrong hash.
///
/// # Errors
///
/// [`AssembleError::Unmasked`] cannot fire here in practice — the whole section scrubbed clean at
/// step 3, and each block is a substring of it — but it is propagated rather than swallowed.
fn surviving_audit(
    spec: &PromptSpec,
    kept: &[usize],
    scrubber: &dyn Scrubber,
) -> Result<excerpt::ExcerptAudit, AssembleError> {
    let mut audit = spec.excerpts.audit.clone();
    audit.files = Vec::new();
    let mut surviving: Vec<&excerpt::Excerpt> = kept
        .iter()
        .filter_map(|index| spec.excerpts.files.get(*index))
        .collect();
    surviving.sort_by(|a, b| {
        a.repo
            .as_bytes()
            .cmp(b.repo.as_bytes())
            .then_with(|| a.path.as_bytes().cmp(b.path.as_bytes()))
    });
    for file in surviving {
        let block = scrub_text(
            scrubber,
            &render::file_block(file),
            &SectionName::Excerpts.render(),
        )?;
        audit.files.push(excerpt::file_record(file, &block));
    }
    Ok(audit)
}

/// `trim_record.notes`: the caller's first (plan D103's declared stand-ins), then the excerpt
/// pass's. Both are conditions that are not errors (§5.1 `:1549`).
fn notes(spec: &PromptSpec) -> Vec<String> {
    let mut notes = spec.notes.clone();
    notes.extend(spec.excerpts.notes.iter().cloned());
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_names_are_one_vocabulary_with_two_uses() {
        assert_eq!(
            SectionName::Documents("plan".to_owned()).render(),
            "documents:plan"
        );
        assert_eq!(SectionName::JudgeCandidate(2).render(), "judge_candidate:2");
        assert_eq!(SectionName::Box.to_string(), "box");
        assert_eq!(SectionName::Persona.render(), "persona");
        assert_eq!(SectionName::Memory.render(), "memory");
        assert_eq!(SectionName::Part.render(), "part");
        assert_eq!(SectionName::Premerge.render(), "premerge");
        assert_eq!(SectionName::Parts.render(), "parts");
        assert_eq!(SectionName::Commands.render(), "commands");
        assert_eq!(
            serde_json::to_value(SectionName::VerifyFailure).expect("a string"),
            Value::String("verify_failure".to_owned()),
            "the `name=` attribute and the `sections[].name` key are one function"
        );
    }

    #[test]
    fn the_protected_set_is_role_dependent_only_for_failure_reason() {
        for role in [
            TemplateRole::Phase,
            TemplateRole::Judge,
            TemplateRole::Handoff,
        ] {
            for name in [
                SectionName::Template,
                SectionName::Persona,
                SectionName::Part,
                SectionName::Premerge,
                SectionName::Box,
                SectionName::Skills,
                SectionName::Commands,
                SectionName::CommandQueue,
                SectionName::Output,
            ] {
                assert!(name.is_protected(role), "{name} is protected in {role:?}");
            }
            for name in [
                SectionName::Item,
                SectionName::Memory,
                SectionName::Parts,
                SectionName::Documents("plan".to_owned()),
                SectionName::Upstream,
                SectionName::Excerpts,
                SectionName::VerifyFailure,
                SectionName::PreviousDiff,
                SectionName::JudgeTask,
                SectionName::JudgeCandidate(0),
                SectionName::StepSummary,
                SectionName::DiffSoFar,
            ] {
                assert!(!name.is_protected(role), "{name} is trimmable in {role:?}");
            }
        }
        assert!(SectionName::FailureReason.is_protected(TemplateRole::Handoff));
        assert!(!SectionName::FailureReason.is_protected(TemplateRole::Phase));
    }

    /// MOD-9 D116: a refused repo slug or path is withheld from matching, counted, never named;
    /// a repo stays reached when every path under it goes (D132).
    #[test]
    fn drop_unmaskable_files_withholds_and_counts_without_naming() {
        let scrubber = crate::scrub::MinimalScrubber::new([]);
        let mut files = StepFiles::default();
        for (repo, path) in [
            ("htui", "src/a.rs"),
            ("htui", "src/sk-live0123456789abcdefghij.rs"),
            ("htui", "docs/ghp_0123456789abcdefghijklmnopqrstuvwxyz.md"),
            ("sk-repo0123456789abcdefghij", "x.rs"),
        ] {
            files.insert(repo, path);
        }

        let note = drop_unmaskable_files(&mut files, &scrubber);
        assert_eq!(
            note.as_deref(),
            Some("skills: 3 path(s) withheld from glob matching; the scrubber refused them")
        );
        let note = note.unwrap_or_default();
        assert!(
            !note.contains("sk-") && !note.contains("ghp_"),
            "the note names nothing"
        );
        let mut kept = StepFiles::default();
        kept.insert("htui", "src/a.rs");
        kept.reach("sk-repo0123456789abcdefghij");
        assert_eq!(files, kept, "the refused repo stays reached with no file");

        assert_eq!(
            drop_unmaskable_files(&mut files, &scrubber),
            None,
            "nothing left to withhold"
        );
        assert_eq!(files, kept);
    }

    /// MOD-9 D116, D117 (review finding 2): `assemble` masks the joined `repo:path`, so a path
    /// whose repo and path each scrub clean but whose join the scrubber refuses is withheld too.
    /// A secret `i:X` spans the separator: `htui:Xsk-1234567890abcdefghij.rs` masks to
    /// `htu[REDACTED]sk-1234567890abcdefghij.rs`, where `sk-` now starts a token.
    #[test]
    fn drop_unmaskable_files_withholds_a_path_whose_join_the_scrubber_refuses() {
        let scrubber = crate::scrub::MinimalScrubber::new(["i:X".to_owned()]);
        assert_eq!(refused_rule(&scrubber, "htui"), None);
        assert_eq!(refused_rule(&scrubber, "Xsk-1234567890abcdefghij.rs"), None);
        assert!(
            refused_rule(&scrubber, "htui:Xsk-1234567890abcdefghij.rs").is_some(),
            "the joined form trips a pattern rule once masked"
        );
        let mut files = StepFiles::default();
        files.insert("htui", "Xsk-1234567890abcdefghij.rs");
        files.insert("htui", "src/a.rs");

        assert_eq!(
            drop_unmaskable_files(&mut files, &scrubber).as_deref(),
            Some("skills: 1 path(s) withheld from glob matching; the scrubber refused them")
        );
        let mut kept = StepFiles::default();
        kept.insert("htui", "src/a.rs");
        assert_eq!(files, kept);

        // What `assemble` would have done with it as the recorded match.
        let mut matched = "htui:Xsk-1234567890abcdefghij.rs".to_owned();
        assert!(
            mask(&scrubber, &mut matched, "skills").is_err(),
            "`assemble` refuses the joined path"
        );
    }

    /// MOD-9 D116 (review finding 1): a repo slug is scrubbed once, however many paths it holds.
    #[test]
    fn drop_unmaskable_files_scrubs_each_repo_slug_once() {
        /// Counts the scrubs of one exact string, and delegates.
        #[derive(Debug)]
        struct Counting {
            inner: crate::scrub::MinimalScrubber,
            of: &'static str,
            calls: std::sync::atomic::AtomicUsize,
        }
        impl Scrubber for Counting {
            fn scrub(&self, value: &mut Value) -> Result<(), crate::scrub::Unmasked> {
                if value.as_str() == Some(self.of) {
                    self.calls
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                self.inner.scrub(value)
            }
        }
        let scrubber = Counting {
            inner: crate::scrub::MinimalScrubber::new([]),
            of: "htui",
            calls: std::sync::atomic::AtomicUsize::new(0),
        };
        let mut files = StepFiles::default();
        for path in [
            "src/a.rs",
            "src/b.rs",
            "src/c.rs",
            "src/sk-live0123456789abcdefghij.rs",
        ] {
            files.insert("htui", path);
        }
        files.insert("docs", "guide.md");

        assert!(drop_unmaskable_files(&mut files, &scrubber).is_some());
        assert_eq!(
            scrubber.calls.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "`htui` holds four paths and is scrubbed once"
        );
    }
}

/// [`excerpt_residual`] and [`drop_unmaskable_excerpts`] (MOD-7 milestone 4, D118, D129), over the
/// `test-support` fixtures.
#[cfg(all(test, feature = "test-support"))]
mod residual_tests {
    use super::*;
    use crate::prompt::excerpt::{Excerpt, ExcerptAudit, ExcerptReason};
    use crate::prompt::fixtures;
    use crate::scrub::MinimalScrubber;

    /// One excerpt file with the given repo, path and content, and nothing else interesting.
    fn file(repo: &str, path: &str, content: &str, rank: u32) -> Excerpt {
        Excerpt {
            repo: repo.to_owned(),
            path: path.to_owned(),
            first_line: 1,
            last_line: 1,
            truncated: false,
            elided_lines: 0,
            elided_bytes: 0,
            rank,
            weight: 100,
            reason: ExcerptReason::TouchedPath,
            provider: None,
            content: content.to_owned(),
        }
    }

    /// `target - estimated_after` of `spec` assembled with no excerpts, the number the residual is
    /// defined as.
    fn room_without_excerpts(spec: &PromptSpec) -> i64 {
        let bare = PromptSpec {
            excerpts: ExcerptSet::default(),
            ..spec.clone()
        };
        let assembled = assemble(&bare, &MinimalScrubber::new([])).expect("the fixture assembles");
        assembled.trim.target - assembled.trim.estimated_after
    }

    #[test]
    fn excerpt_residual_is_the_room_left_under_the_target() {
        let spec = fixtures::phase_all_empty();
        let residual =
            excerpt_residual(&spec, &MinimalScrubber::new([])).expect("the fixture assembles");
        assert_eq!(residual, room_without_excerpts(&spec));
        assert!(residual > 0, "an all-empty phase leaves room: {residual}");
    }

    #[test]
    fn excerpt_residual_ignores_the_specs_own_excerpts() {
        let bare = fixtures::phase_all_empty();
        let mut spec = bare.clone();
        spec.excerpts.files = vec![
            file("htui", "src/lib.rs", "pub fn marker() {}\n", 1),
            file("htui", "src/main.rs", "fn main() {}\n", 2),
        ];
        let scrubber = MinimalScrubber::new([]);
        assert_eq!(
            excerpt_residual(&spec, &scrubber).expect("the fixture assembles"),
            excerpt_residual(&bare, &scrubber).expect("the fixture assembles"),
        );
    }

    #[test]
    fn excerpt_residual_is_never_negative() {
        let spec = fixtures::phase_oversize();
        let residual =
            excerpt_residual(&spec, &MinimalScrubber::new([])).expect("the fixture assembles");
        assert!(residual >= 0, "{residual}");
        assert_eq!(residual, room_without_excerpts(&spec).max(0));
    }

    #[test]
    fn excerpt_residual_passes_an_assemble_error_through() {
        let mut spec = fixtures::phase_all_empty();
        spec.body = "{{no_such_placeholder}}".to_owned();
        let refused = excerpt_residual(&spec, &MinimalScrubber::new([]));
        assert!(
            matches!(refused, Err(AssembleError::UnknownPlaceholder { .. })),
            "{refused:?}"
        );
    }

    #[test]
    fn drop_unmaskable_excerpts_drops_and_names_the_file() {
        let audit = ExcerptAudit {
            considered: 7,
            selected: 2,
            ..ExcerptAudit::default()
        };
        let mut set = ExcerptSet {
            files: vec![
                file("htui", "src/lib.rs", "pub fn marker() {}\n", 1),
                file(
                    "htui",
                    "src/key.rs",
                    "-----BEGIN RSA PRIVATE KEY-----\nMIIE\n",
                    2,
                ),
            ],
            audit: audit.clone(),
            notes: vec!["a note from the pass".to_owned()],
        };
        drop_unmaskable_excerpts(&mut set, &MinimalScrubber::new([]));
        assert_eq!(set.files.len(), 1);
        assert_eq!(set.files[0].path, "src/lib.rs");
        assert_eq!(set.files[0].rank, 1, "a survivor keeps its rank");
        assert_eq!(
            set.notes,
            vec![
                "a note from the pass".to_owned(),
                "excerpt: `htui:src/key.rs` dropped; the scrubber refused it (rule \
                 `private_key_pem`)"
                    .to_owned(),
            ]
        );
        assert_eq!(set.audit, audit, "the audit is left as it is");
    }

    #[test]
    fn drop_unmaskable_excerpts_never_names_a_refused_path() {
        let mut set = ExcerptSet {
            files: vec![
                file(
                    "htui",
                    "src/sk-live0123456789abcdef.rs",
                    "fn quiet() {}\n",
                    1,
                ),
                file(
                    "sk-repo0123456789abcdefghij",
                    "src/lib.rs",
                    "fn quiet() {}\n",
                    2,
                ),
            ],
            ..ExcerptSet::default()
        };
        drop_unmaskable_excerpts(&mut set, &MinimalScrubber::new([]));
        assert!(set.files.is_empty());
        assert_eq!(set.notes.len(), 2, "{:?}", set.notes);
        assert!(
            set.notes[0].starts_with("excerpt: a file in repo `htui` dropped"),
            "{}",
            set.notes[0]
        );
        assert!(
            set.notes[1].starts_with("excerpt: a file dropped; the scrubber refused its repo slug"),
            "{}",
            set.notes[1]
        );
        for note in &set.notes {
            assert!(
                !note.contains("sk-"),
                "a note names a refused string: {note}"
            );
        }
    }

    #[test]
    fn drop_unmaskable_excerpts_keeps_a_file_whose_secret_masks() {
        let mut set = ExcerptSet {
            files: vec![file(
                "htui",
                "src/config.rs",
                "const PASSWORD: &str = \"hunter2hunter2\";\n",
                1,
            )],
            ..ExcerptSet::default()
        };
        let before = set.clone();
        drop_unmaskable_excerpts(
            &mut set,
            &MinimalScrubber::new(["hunter2hunter2".to_owned()]),
        );
        assert_eq!(
            set, before,
            "a secret the scrubber masks is assemble's to mask"
        );
    }

    #[test]
    fn drop_unmaskable_excerpts_never_names_a_masked_path() {
        let mut set = ExcerptSet {
            files: vec![file(
                "htui",
                "deploy/hunter2hunter2.pem",
                "-----BEGIN RSA PRIVATE KEY-----\nMIIE\n",
                1,
            )],
            ..ExcerptSet::default()
        };
        drop_unmaskable_excerpts(
            &mut set,
            &MinimalScrubber::new(["hunter2hunter2".to_owned()]),
        );
        assert!(set.files.is_empty(), "the unmaskable file is dropped");
        assert_eq!(set.notes.len(), 1, "{:?}", set.notes);
        assert!(
            set.notes[0].starts_with("excerpt: a file in repo `htui` dropped"),
            "{}",
            set.notes[0]
        );
        for note in &set.notes {
            assert!(
                !note.contains("hunter2hunter2"),
                "a note names a masked string: {note}"
            );
        }
    }
    #[test]
    fn withhold_unmaskable_notes_replaces_every_note_naming_a_masked_or_refused_string() {
        let clean = "excerpt: repo `htui` hit the scan cap of 10 files; the listing is partial";
        let mut notes = vec![
            "excerpt: `htui:deploy/hunter2hunter2/big.rs` is 999 bytes, over max_file_bytes (10); \
             skipped"
                .to_owned(),
            clean.to_owned(),
            "excerpt: `htui:src/sk-live0123456789abcdef.rs` could not be read: gone".to_owned(),
        ];
        withhold_unmaskable_notes(
            &mut notes,
            &MinimalScrubber::new(["hunter2hunter2".to_owned()]),
        );
        assert_eq!(
            notes,
            vec![
                WITHHELD_NOTE.to_owned(),
                clean.to_owned(),
                WITHHELD_NOTE.to_owned(),
            ],
            "a note the scrubber changes is withheld, one it leaves alone is kept in place"
        );
        for note in &notes {
            assert!(!note.contains("hunter2hunter2"), "{note}");
            assert!(!note.contains("sk-"), "{note}");
        }
    }

    /// MOD-55 P2: a refusal carries the section and the rule; its `Debug` and `Display` spell
    /// neither the key nor a pointer.
    #[test]
    fn scrub_section_names_the_section_never_the_text() {
        let key = format!("ghp_{}", "A1b2".repeat(9));
        let refused = scrub_section(
            &MinimalScrubber::new([]),
            &format!("use {key} here"),
            "body",
        )
        .expect_err("a GitHub token pattern is refused");
        assert_eq!(
            refused,
            SectionRefused {
                section: "body",
                rule: "github_token",
            }
        );
        for rendered in [format!("{refused:?}"), refused.to_string()] {
            assert!(!rendered.contains(&key), "{rendered}");
            assert!(!rendered.contains("ghp_"), "{rendered}");
            assert!(!rendered.contains("path"), "{rendered}");
        }
        assert_eq!(
            refused.to_string(),
            "the body matches the github_token rule"
        );
    }

    /// MOD-55 T1: `scrub_text` over the shared core still reports `AssembleError::Unmasked` with
    /// the lone string's pointer.
    #[test]
    fn scrub_text_still_reports_the_pointer() {
        let key = format!("ghp_{}", "A1b2".repeat(9));
        let refused = scrub_text(&MinimalScrubber::new([]), &key, "item")
            .expect_err("a GitHub token pattern is refused");
        assert_eq!(
            refused,
            AssembleError::Unmasked {
                section: "item".to_owned(),
                rule: "github_token",
                path: String::new(),
            }
        );
        assert_eq!(
            scrub_text(
                &MinimalScrubber::new(["hunter2-secret".to_owned()]),
                "pw hunter2-secret",
                "item",
            ),
            Ok("pw [REDACTED]".to_owned())
        );
    }
}
