//! MOD-164 D9, D10: the capture core, pure. When a finished item run earns a capture step
//! ([`capture_trigger`]), what evidence the light model is shown ([`EvidencePack`]), the fixed
//! prompt it is given ([`capture_prompt`]), and how its answer is checked before anything reaches
//! the store ([`parse_capture`]).
//!
//! Nothing here touches a store, a clock or a session: the engine (`htui-orch`'s
//! `engine/capture.rs`) reads the steps and their command output, hands them in, and writes what
//! [`parse_capture`] keeps through `WriteStore::write_run_memory`.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::Value;

use crate::model::memory::{
    MEMORY_BODY_MAX, MEMORY_PIN_PATHS_MAX, MEMORY_RUN_WRITE_CAP, MEMORY_STAMPS_MAX,
    MEMORY_SUBJECT_MAX, MemoryBody, MemoryCitation, MemoryEvidence, MemoryKind, MemorySubject,
    MemoryTextError, NewMemoryPin, NewRunMemory, normalise_pin_path,
};
use crate::model::requirement::Requirement;
use crate::model::run::{GateOutcome, RunStep, StepRole, StepStatus, VerifyOutcome};
use crate::model::{MemoryEntryId, StepId};
use crate::prompt::digest::{canonical, sha256_hex};
use crate::prompt::excerpt::ExcerptAudit;
use crate::prompt::trim::TemplateRecord;
use crate::prompt::{
    AssembledPrompt, Budget, BudgetSource, Section, SectionName, TemplateRole, TokenEstimator,
    TrimRecord, TrimStrategy,
};
use crate::scrub::Scrubber;

/// D10: the cap, in `chars-v2` tokens, on the evidence pack's rendered text. Output tails are cut
/// first, then whole oldest blocks.
pub const CAPTURE_INPUT_TOKEN_CAP: i64 = 6_000;

/// D10: the cap, in `chars-v2` tokens, on the capture step's answer. A longer answer is refused
/// whole.
pub const CAPTURE_OUTPUT_TOKEN_CAP: i64 = 2_000;

/// D10: the shortest quote, in characters after trimming, a citation may carry.
pub const CAPTURE_QUOTE_MIN: usize = 12;

/// `trim_record.template.name` of a capture prompt. Not a `prompt_template` row: the text is
/// internal and fixed.
pub const CAPTURE_TEMPLATE: &str = "capture";

/// `trim_record.v` as `assemble` writes it (`prompt/trim.rs` `RECORD_VERSION`, private there).
/// `tests/capture.rs` pins the two equal.
const TRIM_RECORD_VERSION: u8 = 7;

/// MOD-166 D6: how many of the item's cited requirement keys [`capture_prompt`] lists.
pub const CAPTURE_CITED_KEYS_MAX: usize = 20;

/// MOD-166 D6: the longest requirement body excerpt, in characters, [`capture_prompt`] shows
/// beside a cited key.
pub const CAPTURE_EXCERPT_MAX: usize = 100;

/// A tail longer than this many characters cannot fit the pack at any `chars-v2` rate, so the
/// search starts here rather than at a megabyte of build log.
const TAIL_CEILING: usize = 3 * 6_000;

/// Why a run earns a capture step (D9): the first signal in walk order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaptureReason {
    /// A step ended `failed`.
    StepFailed,
    /// A step ran a second or later attempt.
    Retried,
    /// A step's verify command failed.
    VerifyFailed,
    /// A gate answered `rejected` or `retried`.
    GateRejected,
}

impl CaptureReason {
    /// The one spelling, for notes and logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StepFailed => "step_failed",
            Self::Retried => "retried",
            Self::VerifyFailed => "verify_failed",
            Self::GateRejected => "gate_rejected",
        }
    }
}

/// D9: whether a run's steps earn a capture step, and why. Only rows that are not stage rows and
/// have `fanout_index >= 0` count, so a judge or a stage (`capture` included) never triggers one.
/// The rows are read in walk order (position, attempt), and the first signal is the answer.
#[must_use]
pub fn capture_trigger(steps: &[RunStep]) -> Option<CaptureReason> {
    walk_order(steps).into_iter().find_map(signal)
}

/// The steps D9 reads, in walk order: position, attempt, then fan-out index and id so the order
/// is total. Walk order is by position, not by time: the "oldest" blocks the pack drops first are
/// the ones at the lowest walk positions, which on a branching graph need not be the first to run.
fn walk_order(steps: &[RunStep]) -> Vec<&RunStep> {
    let mut rows: Vec<&RunStep> = steps.iter().filter(|step| counts(step)).collect();
    rows.sort_by_key(|step| {
        (
            step.position,
            step.attempt,
            step.fanout_index,
            step.id.as_uuid(),
        )
    });
    rows
}

/// D9's row filter: not a stage row, not a judge.
fn counts(step: &RunStep) -> bool {
    step.role != StepRole::Stage && step.fanout_index >= 0
}

/// D9's per-row signal.
fn signal(step: &RunStep) -> Option<CaptureReason> {
    if step.status == StepStatus::Failed {
        Some(CaptureReason::StepFailed)
    } else if step.verify_outcome == Some(VerifyOutcome::Fail) {
        Some(CaptureReason::VerifyFailed)
    } else if matches!(
        step.gate_outcome,
        Some(GateOutcome::Rejected | GateOutcome::Retried)
    ) {
        Some(CaptureReason::GateRejected)
    } else if step.attempt > 1 {
        Some(CaptureReason::Retried)
    } else {
        None
    }
}

/// A failed attempt, in the sense the win is measured against: D9's signals less the retry
/// itself.
fn failed_attempt(step: &RunStep) -> bool {
    matches!(
        signal(step),
        Some(CaptureReason::StepFailed | CaptureReason::VerifyFailed | CaptureReason::GateRejected)
    )
}

/// One step's evidence, as the capture prompt shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceBlock {
    /// `S1..Sn`, in walk order: the name the model cites.
    pub label: String,
    /// The step the block describes.
    pub step_id: StepId,
    /// The rendered block, `<block label="…">` to `</block>`: htui's fixed label lines around
    /// the step's [`spans`](Self::spans).
    pub text: String,
    /// The step's own evidence as the block shows it: its `gate_note` and its output tail (cut
    /// as rendered). A citation's quote must be a substring of one of these, never of htui's
    /// fixed wording, so quoting a label line (`passed after a failed attempt`, `phase: …`) cites
    /// nothing.
    pub spans: Vec<String>,
}

/// D10: the evidence a capture step is shown, one [`EvidenceBlock`] per notable step, within
/// [`CAPTURE_INPUT_TOKEN_CAP`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidencePack {
    blocks: Vec<EvidenceBlock>,
    dropped: usize,
}

/// A notable step before rendering: the row, whether it is the win, and its output.
struct Notable<'a> {
    step: &'a RunStep,
    win: bool,
    output: Option<&'a str>,
}

impl EvidencePack {
    /// Builds the pack from a run's steps and, per step, its latest `command_run.output`.
    ///
    /// A step is notable if it meets D9's row signal, or if it is the passing attempt right after a
    /// failed attempt at the same position (the win, which a retry always is, and which its block
    /// says). Blocks are labelled `S1..Sn` in walk order. Over [`CAPTURE_INPUT_TOKEN_CAP`]
    /// (`chars-v2`), the output tails are cut first, every block to the same length and keeping
    /// the end, where a failure prints; when even no tail at all does not fit, the oldest blocks
    /// are dropped whole and the rest relabelled from `S1`. "Oldest" is the lowest walk position
    /// (position, then attempt), not the earliest to run.
    #[must_use]
    pub fn build(steps: &[RunStep], outputs: &BTreeMap<StepId, String>) -> Self {
        let rows = walk_order(steps);
        let notable: Vec<Notable<'_>> = rows
            .iter()
            .filter_map(|step| {
                let win = step.status == StepStatus::Done
                    && rows.iter().any(|other| {
                        other.position == step.position
                            && other.attempt == step.attempt - 1
                            && failed_attempt(other)
                    });
                (win || signal(step).is_some()).then(|| Notable {
                    step,
                    win,
                    output: outputs.get(&step.id).map(|out| out.trim_end()),
                })
            })
            .collect();

        for dropped in 0..notable.len() {
            let kept = &notable[dropped..];
            if let Some(blocks) = fit(kept) {
                return Self { blocks, dropped };
            }
        }
        Self {
            blocks: Vec::new(),
            dropped: notable.len(),
        }
    }

    /// The blocks, in label order.
    #[must_use]
    pub fn blocks(&self) -> &[EvidenceBlock] {
        &self.blocks
    }

    /// The block a label names; labels are exact (`S1`, never `s1`).
    #[must_use]
    pub fn block(&self, label: &str) -> Option<&EvidenceBlock> {
        self.blocks.iter().find(|block| block.label == label)
    }

    /// The step a label names.
    #[must_use]
    pub fn step_of(&self, label: &str) -> Option<StepId> {
        self.block(label).map(|block| block.step_id)
    }

    /// The rendered pack: every block, in order.
    #[must_use]
    pub fn text(&self) -> String {
        self.blocks
            .iter()
            .map(|block| block.text.as_str())
            .collect()
    }

    /// [`text`](Self::text)'s `chars-v2` estimate; at most [`CAPTURE_INPUT_TOKEN_CAP`].
    #[must_use]
    pub fn tokens(&self) -> i64 {
        TokenEstimator::DEFAULT.estimate(&self.text())
    }

    /// Whether no step was notable, or none fitted.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// How many of the oldest notable steps were dropped to meet the cap.
    #[must_use]
    pub const fn dropped_blocks(&self) -> usize {
        self.dropped
    }
}

/// The longest common tail length at which `kept` fits the cap, rendered; `None` when not even
/// tail-less blocks fit.
fn fit(kept: &[Notable<'_>]) -> Option<Vec<EvidenceBlock>> {
    let longest = kept
        .iter()
        .filter_map(|notable| notable.output.map(|out| out.chars().count()))
        .max()
        .unwrap_or(0);
    let render = |limit: usize| -> (Vec<EvidenceBlock>, bool) {
        let blocks: Vec<EvidenceBlock> = kept
            .iter()
            .enumerate()
            .map(|(index, notable)| render_block(index + 1, notable, limit))
            .collect();
        let text: String = blocks.iter().map(|block| block.text.as_str()).collect();
        let fits = TokenEstimator::DEFAULT.estimate(&text) <= CAPTURE_INPUT_TOKEN_CAP;
        (blocks, fits)
    };

    let ceiling = longest.min(TAIL_CEILING);
    let (blocks, fits) = render(ceiling);
    if fits {
        return Some(blocks);
    }
    let (mut best, fits) = render(0);
    if !fits {
        return None;
    }
    // The cost is monotone in the limit, near enough: the search records only limits it measured
    // as fitting, so the answer fits whatever the estimator's span toggles do.
    let (mut low, mut high) = (1, ceiling.saturating_sub(1));
    while low <= high {
        let mid = low + (high - low) / 2;
        let (blocks, fits) = render(mid);
        if fits {
            best = blocks;
            low = mid + 1;
        } else {
            high = mid - 1;
        }
    }
    Some(best)
}

/// One block, its output cut to the last `limit` characters.
fn render_block(number: usize, notable: &Notable<'_>, limit: usize) -> EvidenceBlock {
    let step = notable.step;
    let label = format!("S{number}");
    let mut spans = Vec::new();
    let mut text = format!(
        "<block label=\"{label}\">\nphase: {}\nattempt: {}\nstatus: {}\n",
        step.phase_name,
        step.attempt,
        step.status.as_str()
    );
    if let Some(code) = step.exit_code {
        text.push_str(&format!("exit_code: {code}\n"));
    }
    if let Some(verify) = step.verify_outcome {
        text.push_str(&format!("verify: {}\n", verify.as_str()));
    }
    if let Some(gate) = step.gate_outcome {
        text.push_str(&format!("gate: {}\n", gate.as_str()));
    }
    if let Some(note) = &step.gate_note {
        text.push_str(&format!("gate_note: {note}\n"));
        spans.push(note.clone());
    }
    if notable.win {
        text.push_str("result: passed after a failed attempt at this phase\n");
    }
    if let Some(output) = notable.output.filter(|out| !out.is_empty()) {
        text.push_str("output (tail):\n");
        let total = output.chars().count();
        if total > limit {
            let cut = total - limit;
            let start = output
                .char_indices()
                .nth(cut)
                .map_or(output.len(), |(at, _)| at);
            text.push_str(&format!("[… {cut} earlier characters cut]\n"));
            text.push_str(&output[start..]);
            spans.push(output[start..].to_owned());
        } else {
            text.push_str(output);
            spans.push(output.to_owned());
        }
        text.push('\n');
    }
    text.push_str("</block>\n");
    EvidenceBlock {
        label,
        step_id: step.id,
        text,
        spans,
    }
}

/// MOD-166 D6: one requirement key the run's item cites, as [`capture_prompt`] lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitedKey {
    /// The key (`R-<AREA>-<N>`).
    pub key: String,
    /// The start of the requirement's body. The prompt folds its whitespace and keeps at most
    /// [`CAPTURE_EXCERPT_MAX`] characters.
    pub excerpt: String,
}

/// D10: the capture step's prompt, an internal fixed text around the pack.
///
/// MOD-166 D6: it also asks for optional repo-relative `paths` (at most
/// [`MEMORY_PIN_PATHS_MAX`]) and, when `cited` is not empty, optional `requirements` keys taken
/// only from the first [`CAPTURE_CITED_KEYS_MAX`] of `cited`, each listed with its excerpt. With
/// no citations the requirements rule and field are left out.
///
/// Built in `assemble`'s shape, because the engine's recorder takes an [`AssembledPrompt`]: the
/// text is canonical, nothing is undigested (so `digest_text` is the text), the digest is its
/// `sha256`, and the record carries one `template` section holding the whole estimate. The record
/// names the template [`CAPTURE_TEMPLATE`] at version 1, and its budget is the two caps together.
#[must_use]
pub fn capture_prompt(pack: &EvidencePack, cited: &[CitedKey]) -> AssembledPrompt {
    let listed = &cited[..cited.len().min(CAPTURE_CITED_KEYS_MAX)];
    let (requirements_rule, requirements_field) = if listed.is_empty() {
        (String::new(), "")
    } else {
        let mut rule = format!(
            "- Optionally, name in \"requirements\" at most {MEMORY_STAMPS_MAX} requirement keys \
             the entry rests on, only keys from this list:\n"
        );
        for key in listed {
            rule.push_str(&format!("  - {}: {}\n", key.key, excerpt(&key.excerpt)));
        }
        (rule, "\"requirements\":[\"R-AREA-1\"],")
    };
    let text = canonical(&format!(
        "You are the capture step of a finished htui run. The run hit trouble: a failure, a \
         retry, a failed verify or a rejected gate. Below is the evidence from its notable steps, \
         one block per step, {labels}.\n\n\
         Write down what this run teaches about the project, as memory entries that later runs \
         on this project will be shown.\n\n\
         Rules:\n\
         - Write at most {cap} entries.\n\
         - Each entry's kind is one of: fact, decision, gotcha, lesson.\n\
         - A subject is at most {subject} characters; a body is at most {body} characters.\n\
         - Every entry cites at least one block, with a verbatim quote of at least {quote} \
         characters copied from that block.\n\
         - Write lasting project knowledge, not a story of the run.\n\
         - Zero entries is a valid answer: write none when the run teaches nothing lasting.\n\
         - Optionally, name in \"paths\" at most {paths} repo-relative file paths the entry is \
         about, such as src/lib.rs.\n\
         {requirements_rule}\
         - Call `document_write` once, with this JSON as the document body and nothing else:\n\
         {{\"entries\":[{{\"kind\":\"gotcha\",\"subject\":\"...\",\"body\":\"...\",\
         \"paths\":[\"src/lib.rs\"],{requirements_field}\
         \"evidence\":[{{\"block\":\"S1\",\"quote\":\"...\"}}]}}]}}\n\n\
         <evidence>\n{pack}</evidence>\n",
        labels = match pack.blocks.len() {
            0 => "but no block fitted".to_owned(),
            1 => "labelled S1".to_owned(),
            count => format!("labelled S1 to S{count}"),
        },
        cap = MEMORY_RUN_WRITE_CAP,
        subject = MEMORY_SUBJECT_MAX,
        body = MEMORY_BODY_MAX,
        quote = CAPTURE_QUOTE_MIN,
        paths = MEMORY_PIN_PATHS_MAX,
        pack = pack.text(),
    ));
    let estimator = TokenEstimator::DEFAULT;
    let tokens = estimator.estimate(&text);
    let budget = Budget {
        tokens: CAPTURE_INPUT_TOKEN_CAP + CAPTURE_OUTPUT_TOKEN_CAP,
        source: BudgetSource::AppSettingDefault,
        reserve_bp: 0,
    };
    let sections = vec![Section {
        name: SectionName::Template,
        tokens_before: tokens,
        tokens_after: tokens,
        strategy: TrimStrategy::None,
        trimmed: false,
        elided_lines: None,
        elided_bytes: None,
        stubbed: None,
        dropped: None,
    }];
    let notes = if pack.dropped == 0 {
        Vec::new()
    } else {
        vec![format!(
            "capture: dropped the {} oldest evidence blocks to meet the {CAPTURE_INPUT_TOKEN_CAP}-token cap",
            pack.dropped
        )]
    };
    let trim = TrimRecord {
        v: TRIM_RECORD_VERSION,
        template: TemplateRecord {
            name: CAPTURE_TEMPLATE.to_owned(),
            version: 1,
            role: TemplateRole::Phase,
        },
        budget: budget.tokens,
        budget_source: budget.source,
        reserve: budget.reserve(),
        target: budget.target(),
        estimator: estimator.id,
        estimated_before: tokens,
        estimated_after: tokens,
        sections: sections.clone(),
        skill_choices: Vec::new(),
        mcp_choices: Vec::new(),
        command_choices: Vec::new(),
        env_choices: Vec::new(),
        undigested: Vec::new(),
        memory: None,
        excerpts: ExcerptAudit::default(),
        notes,
    };
    AssembledPrompt {
        digest: sha256_hex(&text),
        digest_text: text.clone(),
        text,
        sections,
        trim,
    }
}

/// A cited key's excerpt as the prompt shows it: whitespace folded to single spaces, then at most
/// [`CAPTURE_EXCERPT_MAX`] characters, the last an ellipsis when it was cut.
fn excerpt(raw: &str) -> String {
    let folded = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if folded.chars().count() <= CAPTURE_EXCERPT_MAX {
        return folded;
    }
    let mut cut: String = folded.chars().take(CAPTURE_EXCERPT_MAX - 1).collect();
    cut.push('…');
    cut
}

/// One entry [`parse_capture`] kept: everything of a [`NewRunMemory`] but its id, commit and pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedEntry {
    /// The kind.
    pub kind: MemoryKind,
    /// The checked, scrubbed subject.
    pub subject: MemorySubject,
    /// The checked, scrubbed body.
    pub body: MemoryBody,
    /// The citations, labels mapped to steps and quotes scrubbed.
    pub evidence: MemoryEvidence,
    /// MOD-166 D6: the paths the entry names, each [`normalise_pin_path`]'s and scrubbed, unique,
    /// at most [`MEMORY_PIN_PATHS_MAX`]. The engine keeps those that exist at the pinned commit.
    pub paths: Vec<String>,
    /// MOD-166 D6: the requirement keys the entry names, each valid and cited by the run's item,
    /// unique, at most [`MEMORY_STAMPS_MAX`].
    pub requirements: Vec<String>,
}

impl CapturedEntry {
    /// The write argument, with the caller's id, the engine's commit (never the model's) and the
    /// pin the engine built from [`paths`](Self::paths) (D7). The keys go through as they are.
    #[must_use]
    pub fn into_new(
        self,
        id: MemoryEntryId,
        commit: Option<String>,
        pin: Option<NewMemoryPin>,
    ) -> NewRunMemory {
        NewRunMemory {
            id,
            kind: self.kind,
            subject: self.subject,
            body: self.body,
            evidence: self.evidence,
            commit,
            pin,
            requirements: self.requirements,
            carry_stamps: Vec::new(),
            supersedes: None,
        }
    }
}

/// Why [`parse_capture`] dropped one entry. Never carries the entry's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropReason {
    /// The kind is not `fact`, `decision`, `gotcha` or `lesson`.
    BadKind,
    /// [`MemorySubject::new`] refused the subject.
    Subject(MemoryTextError),
    /// [`MemoryBody::new`] refused the body.
    Body(MemoryTextError),
    /// The entry cites nothing.
    NoEvidence,
    /// A citation names a block the pack does not hold.
    UnknownBlock,
    /// A trimmed quote is shorter than [`CAPTURE_QUOTE_MIN`] characters.
    ShortQuote,
    /// A trimmed quote is not a substring of the block it cites.
    QuoteNotFound,
    /// The scrubber refused a quote.
    UnscrubbableQuote {
        /// The scrubber's rule.
        rule: &'static str,
    },
    /// The entry came after [`MEMORY_RUN_WRITE_CAP`] entries were already kept.
    OverCap,
}

impl DropReason {
    /// The one spelling, for the item note.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::BadKind => "bad_kind",
            Self::Subject(_) => "bad_subject",
            Self::Body(_) => "bad_body",
            Self::NoEvidence => "no_evidence",
            Self::UnknownBlock => "unknown_block",
            Self::ShortQuote => "short_quote",
            Self::QuoteNotFound => "quote_not_found",
            Self::UnscrubbableQuote { .. } => "unscrubbable_quote",
            Self::OverCap => "over_cap",
        }
    }
}

/// What [`parse_capture`] made of an answer it accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureOutput {
    /// The entries to write, in answer order.
    pub kept: Vec<CapturedEntry>,
    /// Each dropped entry's index in the answer, and why.
    pub dropped: Vec<(usize, DropReason)>,
    /// MOD-166 D6: how many paths and requirement keys the kept entries lost: invalid, scrubbed,
    /// uncited, duplicate or over the cap. A dropped entry's are not counted.
    pub refs_dropped: usize,
}

/// Why [`parse_capture`] refused an answer whole. Never carries the answer's text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CaptureRefusal {
    /// The answer is estimated over [`CAPTURE_OUTPUT_TOKEN_CAP`].
    #[error("the capture answer is {tokens} tokens, over the {cap}-token cap")]
    TooLarge {
        /// The answer's `chars-v2` estimate.
        tokens: i64,
        /// [`CAPTURE_OUTPUT_TOKEN_CAP`].
        cap: i64,
    },
    /// The answer is not JSON, not the expected shape, or names a field the shape lacks.
    #[error("the capture answer is not the expected JSON (line {line}, column {column})")]
    Malformed {
        /// serde's line, 1-based.
        line: usize,
        /// serde's column, 1-based.
        column: usize,
    },
}

/// The answer's shape: `{"entries":[…]}` and nothing else.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAnswer {
    entries: Vec<RawEntry>,
}

/// One entry as written. `kind` is a string so a bad kind drops the entry rather than refusing
/// the answer; a missing `evidence` reads as empty and drops it the same way.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    kind: String,
    subject: String,
    body: String,
    #[serde(default)]
    evidence: Vec<RawCitation>,
    #[serde(default, deserialize_with = "lenient_refs")]
    paths: RawRefs,
    #[serde(default, deserialize_with = "lenient_refs")]
    requirements: RawRefs,
}

/// MOD-166 D6: `paths` or `requirements` as written, read leniently so refs never refuse the
/// answer: null or missing is empty, a single string is one item, and every item that is not a
/// string is counted in `not_strings` (and so in [`CaptureOutput::refs_dropped`]).
#[derive(Default)]
struct RawRefs {
    items: Vec<String>,
    not_strings: usize,
}

fn lenient_refs<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<RawRefs, D::Error> {
    let mut refs = RawRefs::default();
    let mut take = |value: Value| match value {
        Value::String(item) => refs.items.push(item),
        _ => refs.not_strings += 1,
    };
    match Value::deserialize(deserializer)? {
        Value::Null => {}
        Value::Array(values) => values.into_iter().for_each(&mut take),
        value => take(value),
    }
    Ok(refs)
}

/// One citation as written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCitation {
    block: String,
    quote: String,
}

/// D10: checks the capture step's answer against the pack it was shown.
///
/// The answer is refused whole when it is estimated over [`CAPTURE_OUTPUT_TOKEN_CAP`], or when it
/// does not parse as `{"entries":[{"kind","subject","body","evidence":[{"block","quote"}]}]}`
/// (unknown fields included). Otherwise each entry is kept or dropped with a [`DropReason`]:
/// once [`MEMORY_RUN_WRITE_CAP`] entries are kept, every later one is [`DropReason::OverCap`] (an
/// invalid entry uses up no slot); a kept entry has a known kind, a subject and body
/// [`MemorySubject::new`] / [`MemoryBody::new`] accept (scrubbed, fail-closed), and at least one
/// citation, each naming a block of the pack with a trimmed quote of at least
/// [`CAPTURE_QUOTE_MIN`] characters found in one of that block's evidence
/// [`spans`](EvidenceBlock::spans). Quotes are scrubbed and labels mapped to their [`StepId`].
///
/// MOD-166 D6: an entry may also carry `paths` and `requirements`. A path that
/// [`normalise_pin_path`] refuses or the scrubber refuses or masks, a key that is not
/// [valid](Requirement::key_is_valid) or not in `cited`, a duplicate, and any past
/// [`MEMORY_PIN_PATHS_MAX`] paths or [`MEMORY_STAMPS_MAX`] keys are dropped from the entry, never
/// the entry itself, and counted in [`CaptureOutput::refs_dropped`]. Refs never refuse the answer:
/// null or missing reads as none, a single string as one, and an item that is not a string is
/// dropped and counted the same way.
///
/// # Errors
/// [`CaptureRefusal`] when the answer is refused whole.
pub fn parse_capture(
    body: &str,
    pack: &EvidencePack,
    cited: &BTreeSet<String>,
    scrubber: &dyn Scrubber,
) -> Result<CaptureOutput, CaptureRefusal> {
    let tokens = TokenEstimator::DEFAULT.estimate(body);
    if tokens > CAPTURE_OUTPUT_TOKEN_CAP {
        return Err(CaptureRefusal::TooLarge {
            tokens,
            cap: CAPTURE_OUTPUT_TOKEN_CAP,
        });
    }
    let answer: RawAnswer =
        serde_json::from_str(body).map_err(|error| CaptureRefusal::Malformed {
            line: error.line(),
            column: error.column(),
        })?;
    let cap = usize::try_from(MEMORY_RUN_WRITE_CAP).unwrap_or(usize::MAX);
    let mut output = CaptureOutput {
        kept: Vec::new(),
        dropped: Vec::new(),
        refs_dropped: 0,
    };
    for (index, entry) in answer.entries.into_iter().enumerate() {
        let checked = if output.kept.len() >= cap {
            Err(DropReason::OverCap)
        } else {
            check_entry(entry, pack, cited, scrubber)
        };
        match checked {
            Ok((kept, refs_dropped)) => {
                output.kept.push(kept);
                output.refs_dropped += refs_dropped;
            }
            Err(reason) => output.dropped.push((index, reason)),
        }
    }
    Ok(output)
}

/// One entry's checks, in order: kind, subject, body, evidence; then its paths and keys, which
/// drop only themselves. Answers the entry and how many paths and keys it lost.
fn check_entry(
    entry: RawEntry,
    pack: &EvidencePack,
    cited: &BTreeSet<String>,
    scrubber: &dyn Scrubber,
) -> Result<(CapturedEntry, usize), DropReason> {
    let kind: MemoryKind = entry.kind.parse().map_err(|_| DropReason::BadKind)?;
    let subject = MemorySubject::new(&entry.subject, scrubber).map_err(DropReason::Subject)?;
    let body = MemoryBody::new(&entry.body, scrubber).map_err(DropReason::Body)?;
    if entry.evidence.is_empty() {
        return Err(DropReason::NoEvidence);
    }
    let citations = entry
        .evidence
        .iter()
        .map(|citation| check_citation(citation, pack, scrubber))
        .collect::<Result<Vec<_>, _>>()?;
    let (paths, paths_dropped) = keep_refs(entry.paths.items, MEMORY_PIN_PATHS_MAX, |raw| {
        normalise_pin_path(raw).filter(|path| scrubs_clean(path, scrubber))
    });
    let (requirements, keys_dropped) =
        keep_refs(entry.requirements.items, MEMORY_STAMPS_MAX, |raw| {
            let key = raw.trim();
            (Requirement::key_is_valid(key) && cited.contains(key)).then(|| key.to_owned())
        });
    let paths_dropped = paths_dropped + entry.paths.not_strings;
    let keys_dropped = keys_dropped + entry.requirements.not_strings;
    let entry = CapturedEntry {
        kind,
        subject,
        body,
        evidence: MemoryEvidence { citations },
        paths,
        requirements,
    };
    Ok((entry, paths_dropped + keys_dropped))
}

/// D6: the refs `check` accepts, in answer order, without duplicates, at most `cap`; and how many
/// were dropped. A refused or duplicate ref takes no slot.
fn keep_refs(
    raw: Vec<String>,
    cap: usize,
    check: impl Fn(&str) -> Option<String>,
) -> (Vec<String>, usize) {
    let total = raw.len();
    let mut kept: Vec<String> = Vec::new();
    for value in raw {
        if kept.len() >= cap {
            break;
        }
        if let Some(value) = check(&value)
            && !kept.contains(&value)
        {
            kept.push(value);
        }
    }
    let dropped = total - kept.len();
    (kept, dropped)
}

/// Whether the scrubber leaves `text` as it is: a path it refuses or masks is not a path to pin.
fn scrubs_clean(text: &str, scrubber: &dyn Scrubber) -> bool {
    let mut value = Value::String(text.to_owned());
    scrubber.scrub(&mut value).is_ok() && value.as_str() == Some(text)
}

/// One citation: a known block, a long enough quote found in one of its evidence spans (never in
/// its label lines), scrubbed.
fn check_citation(
    citation: &RawCitation,
    pack: &EvidencePack,
    scrubber: &dyn Scrubber,
) -> Result<MemoryCitation, DropReason> {
    let block = pack
        .block(&citation.block)
        .ok_or(DropReason::UnknownBlock)?;
    let quote = citation.quote.trim();
    if quote.chars().count() < CAPTURE_QUOTE_MIN {
        return Err(DropReason::ShortQuote);
    }
    if !block.spans.iter().any(|span| span.contains(quote)) {
        return Err(DropReason::QuoteNotFound);
    }
    let mut value = Value::String(quote.to_owned());
    scrubber
        .scrub(&mut value)
        .map_err(|unmasked| DropReason::UnscrubbableQuote {
            rule: unmasked.rule,
        })?;
    let Value::String(quote) = value else {
        return Err(DropReason::UnscrubbableQuote {
            rule: "type_changed",
        });
    };
    Ok(MemoryCitation {
        step_id: block.step_id,
        quote,
    })
}
