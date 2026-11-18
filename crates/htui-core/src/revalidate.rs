//! MOD-166 M2 D6, D7: the re-validation core, pure. What evidence the light model is shown for
//! the project's suspect memory entries ([`RevalidationPack`]), the fixed prompt it is given
//! ([`revalidation_prompt`]), and how its answer is checked before anything reaches the store
//! ([`parse_revalidation`]).
//!
//! Nothing here touches a store, a clock, a checkout or a session: the engine (`htui-orch`'s
//! `engine/revalidate.rs`) picks the entries, reads each one's pin diff and requirement texts,
//! hands them in as [`RevalidationInput`]s, and maps what [`parse_revalidation`] keeps to a store
//! verb. The person and trusted rules are not here: the engine maps an [`Answer`] to a verb, and
//! the store enforces them.

use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::Value;

use crate::model::MemoryEntryId;
use crate::model::memory::{
    MEMORY_BODY_MAX, MEMORY_SUSPECT_NOTE_MAX, MemoryBody, MemoryEntry, MemorySource,
    MemoryTextError, SuspectNote,
};
use crate::prompt::digest::{canonical, sha256_hex};
use crate::prompt::excerpt::ExcerptAudit;
use crate::prompt::trim::TemplateRecord;
use crate::prompt::{
    AssembledPrompt, Budget, BudgetSource, Section, SectionName, TemplateRole, TokenEstimator,
    TrimRecord, TrimStrategy,
};
use crate::scrub::Scrubber;

/// D3: how many suspect entries one re-validation turn is offered, the oldest `suspect_since`
/// first. MOD-169 tunes it.
pub const MEMORY_REVALIDATE_CAP: usize = 5;

/// D6: the cap, in `chars-v2` tokens, on the evidence pack's rendered text. Diffs are cut first,
/// then whole entries from the end of the list.
pub const REVALIDATE_INPUT_TOKEN_CAP: i64 = 8_000;

/// D6: the cap, in `chars-v2` tokens, on the re-validation step's answer. A longer answer is
/// refused whole.
pub const REVALIDATE_OUTPUT_TOKEN_CAP: i64 = 2_000;

/// D7: the shortest quote, in characters after trimming, a citation may carry (capture's).
pub const REVALIDATE_QUOTE_MIN: usize = 12;

/// `trim_record.template.name` of a re-validation prompt. Not a `prompt_template` row: the text is
/// internal and fixed.
pub const REVALIDATE_TEMPLATE: &str = "revalidate";

/// `trim_record.v` as `assemble` writes it (`prompt/trim.rs` `RECORD_VERSION`, private there).
/// `tests/revalidate.rs` pins the two equal.
const TRIM_RECORD_VERSION: u8 = 7;

/// A diff longer than this many characters cannot fit the pack at any `chars-v2` rate, so the
/// search starts here rather than at a megabyte of diff.
const DIFF_CEILING: usize = 3 * 8_000;

/// What the engine read of a `pin`-suspect entry's repo: the diff of the entry's pinned paths from
/// its pinned commit to the default-branch head (the isolator's `PinView`, as text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinViewText {
    /// The default-branch head the diff runs to.
    pub head: String,
    /// The unified diff of the pinned paths, as the isolator capped it.
    pub diff: String,
    /// Whether the isolator cut the diff at its own byte cap.
    pub truncated: bool,
}

/// One requirement an entry is stamped with, as it was and as it is, for a
/// `requirement`-suspect entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StampedText {
    /// The requirement's key (`R-<AREA>-<N>`).
    pub key: String,
    /// The version the entry is stamped at.
    pub stamped_version: i32,
    /// The body at that version; `None` when its revision is not recorded.
    pub stamped_body: Option<String>,
    /// The requirement's current version; `None` when it was deleted.
    pub current_version: Option<i32>,
    /// The current body; `None` when it was deleted.
    pub current_body: Option<String>,
}

/// One suspect entry and what the engine read for it, the input of [`RevalidationPack::build`].
#[derive(Debug, Clone, PartialEq)]
pub struct RevalidationInput {
    /// The entry, as read at the row's start; its `version` is the compare-and-set token.
    pub entry: MemoryEntry,
    /// The pin diff, for a `pin`-suspect entry; `None` when the engine could not read it (no
    /// checkout on this box, or the commit is missing here).
    pub pin_view: Option<PinViewText>,
    /// The stamped requirements' texts, for a `requirement`-suspect entry.
    pub requirement_texts: Vec<StampedText>,
}

/// One entry's evidence, as the re-validation prompt shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevalidationBlock {
    /// `E1..En`, in input order: the name the model answers by and cites.
    pub label: String,
    /// The entry the block describes.
    pub entry_id: MemoryEntryId,
    /// The entry's version when it was read: the answer's compare-and-set token.
    pub version: i32,
    /// Whether a person holds the entry: written by one, touched by one, or trusted by one. The
    /// model may only re-confirm it.
    pub held: bool,
    /// Whether the block is a `pin` block that showed its pin's whole diff: one the isolator
    /// read, cut neither at its source nor by the pack to meet [`REVALIDATE_INPUT_TOKEN_CAP`].
    /// Only then may a re-confirm or an amend move the pin to the head (MOD-166 M2 D8): the model
    /// never writes a fresh stamp it could not check.
    pub diff_in_full: bool,
    /// The rendered block, `<block label="…">` to `</block>`: htui's fixed label lines around
    /// the entry's [`spans`](Self::spans).
    pub text: String,
    /// The block's own evidence as it shows it: the entry's old quotes, the diff as cut, and the
    /// stamped and current requirement bodies. A citation's quote must be a substring of one of
    /// these, never of htui's fixed wording.
    pub spans: Vec<String>,
}

/// D6: the evidence a re-validation step is shown, one [`RevalidationBlock`] per suspect entry,
/// within [`REVALIDATE_INPUT_TOKEN_CAP`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevalidationPack {
    blocks: Vec<RevalidationBlock>,
    dropped: usize,
    diffs_cut: bool,
}

impl RevalidationPack {
    /// Builds the pack from the candidates, oldest `suspect_since` first.
    ///
    /// At most [`MEMORY_REVALIDATE_CAP`] entries are offered. Blocks are labelled `E1..En` in
    /// input order. Over [`REVALIDATE_INPUT_TOKEN_CAP`] (`chars-v2`), the diffs are cut first,
    /// every one to the same length and keeping the start; when even no diff at all does not fit,
    /// whole entries are dropped from the end of the list, so the labels stay `E1..`.
    #[must_use]
    pub fn build(inputs: &[RevalidationInput]) -> Self {
        let offered = &inputs[..inputs.len().min(MEMORY_REVALIDATE_CAP)];
        for kept in (1..=offered.len()).rev() {
            if let Some((blocks, diffs_cut)) = fit(&offered[..kept]) {
                return Self {
                    blocks,
                    dropped: inputs.len() - kept,
                    diffs_cut,
                };
            }
        }
        Self {
            blocks: Vec::new(),
            dropped: inputs.len(),
            diffs_cut: false,
        }
    }

    /// The blocks, in label order.
    #[must_use]
    pub fn blocks(&self) -> &[RevalidationBlock] {
        &self.blocks
    }

    /// The block a label names; labels are exact (`E1`, never `e1`).
    #[must_use]
    pub fn block(&self, label: &str) -> Option<&RevalidationBlock> {
        self.blocks.iter().find(|block| block.label == label)
    }

    /// The entry a label names.
    #[must_use]
    pub fn entry_of(&self, label: &str) -> Option<MemoryEntryId> {
        self.block(label).map(|block| block.entry_id)
    }

    /// The rendered pack: every block, in order.
    #[must_use]
    pub fn text(&self) -> String {
        self.blocks
            .iter()
            .map(|block| block.text.as_str())
            .collect()
    }

    /// [`text`](Self::text)'s `chars-v2` estimate; at most [`REVALIDATE_INPUT_TOKEN_CAP`].
    #[must_use]
    pub fn tokens(&self) -> i64 {
        TokenEstimator::DEFAULT.estimate(&self.text())
    }

    /// Whether no entry was offered, or none fitted.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// How many of the given entries were left out, by [`MEMORY_REVALIDATE_CAP`] or to meet the
    /// token cap.
    #[must_use]
    pub const fn dropped_entries(&self) -> usize {
        self.dropped
    }

    /// Whether the pack cut any diff to meet [`REVALIDATE_INPUT_TOKEN_CAP`] (a diff the isolator
    /// cut at its own cap is not this).
    #[must_use]
    pub const fn diffs_cut(&self) -> bool {
        self.diffs_cut
    }
}

/// The longest diff length at which `kept` fits the cap, rendered, and whether any diff was cut
/// to get there; `None` when not even diff-less blocks fit.
fn fit(kept: &[RevalidationInput]) -> Option<(Vec<RevalidationBlock>, bool)> {
    let longest = kept
        .iter()
        .filter_map(|input| input.pin_view.as_ref())
        .map(|view| view.diff.chars().count())
        .max()
        .unwrap_or(0);
    let render = |limit: usize| -> (Vec<RevalidationBlock>, bool) {
        let blocks: Vec<RevalidationBlock> = kept
            .iter()
            .enumerate()
            .map(|(index, input)| render_block(index + 1, input, limit))
            .collect();
        let text: String = blocks.iter().map(|block| block.text.as_str()).collect();
        let fits = TokenEstimator::DEFAULT.estimate(&text) <= REVALIDATE_INPUT_TOKEN_CAP;
        (blocks, fits)
    };

    let ceiling = longest.min(DIFF_CEILING);
    let (blocks, fits) = render(ceiling);
    if fits {
        return Some((blocks, ceiling < longest));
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
    Some((best, true))
}

/// One block, its diff cut to the first `limit` characters.
fn render_block(number: usize, input: &RevalidationInput, limit: usize) -> RevalidationBlock {
    let entry = &input.entry;
    let label = format!("E{number}");
    let held = entry.source == MemorySource::Person
        || entry.freshness.person_touched
        || entry.freshness.trusted;
    let mut spans = Vec::new();
    let mut text = format!(
        "<block label=\"{label}\">\nsubject: {}\nkind: {}\nsource: {}\n",
        entry.subject,
        entry.kind.as_str(),
        entry.source.as_str()
    );
    if entry.freshness.trusted {
        text.push_str("trusted: yes\n");
    }
    if held {
        text.push_str(
            "held: only a person may change this entry; answer reconfirm or leave it out\n",
        );
    }
    let reason = match entry.freshness.suspect {
        Some(suspicion) => {
            text.push_str(&format!(
                "suspect: {} since {}\n",
                suspicion.reason.as_str(),
                suspicion.since.format("%Y-%m-%dT%H:%M:%SZ")
            ));
            Some(suspicion.reason)
        }
        None => None,
    };
    text.push_str(&format!("body:\n{}\n", entry.body));
    let quotes: Vec<&str> = entry
        .evidence
        .iter()
        .flat_map(|evidence| &evidence.citations)
        .map(|citation| citation.quote.as_str())
        .collect();
    if !quotes.is_empty() {
        text.push_str("quotes:\n");
        for quote in quotes {
            text.push_str(&format!("- {quote}\n"));
            spans.push(quote.to_owned());
        }
    }
    let mut diff_in_full = false;
    match reason {
        Some(crate::model::SuspectReason::Pin) => {
            diff_in_full = render_pin(&mut text, &mut spans, input, limit);
        }
        Some(crate::model::SuspectReason::Requirement) => {
            render_requirements(&mut text, &mut spans, &input.requirement_texts);
        }
        Some(crate::model::SuspectReason::Usage) => {
            let baseline = entry.freshness.baseline;
            text.push_str(&format!(
                "since the baseline: shown in {} steps, {} of them failed\n",
                (entry.usage.shown - baseline.shown).max(0),
                (entry.usage.failed - baseline.failed).max(0)
            ));
        }
        None => {}
    }
    text.push_str("</block>\n");
    RevalidationBlock {
        label,
        entry_id: entry.id,
        version: entry.version,
        held,
        diff_in_full,
        text,
        spans,
    }
}

/// The `pin` evidence: the pin, and the diff of its paths as far as `limit` allows. Whether the
/// whole diff was shown: read, and cut neither at its source nor here.
fn render_pin(
    text: &mut String,
    spans: &mut Vec<String>,
    input: &RevalidationInput,
    limit: usize,
) -> bool {
    let pin = input.entry.freshness.pin.as_ref();
    let paths = pin.map_or_else(String::new, |pin| format!(" ({})", pin.paths.join(", ")));
    let commit = pin.map_or("none", |pin| pin.commit.as_str());
    let Some(view) = &input.pin_view else {
        text.push_str(&format!("pin: {commit}{paths}\n"));
        text.push_str(
            "diff: unavailable (no checkout of the repo here, or the commit is missing)\n",
        );
        return false;
    };
    text.push_str(&format!("pin: {commit} -> {}{paths}\n", view.head));
    if view.diff.trim().is_empty() {
        text.push_str("diff: empty\n");
        return !view.truncated;
    }
    text.push_str("diff:\n");
    let total = view.diff.chars().count();
    let shown = if total > limit {
        let end = view
            .diff
            .char_indices()
            .nth(limit)
            .map_or(view.diff.len(), |(at, _)| at);
        &view.diff[..end]
    } else {
        view.diff.as_str()
    };
    text.push_str(shown);
    if !shown.ends_with('\n') {
        text.push('\n');
    }
    if !shown.is_empty() {
        spans.push(shown.to_owned());
    }
    if total > limit {
        text.push_str(&format!(
            "[… {} characters of the diff cut]\n",
            total - limit
        ));
    }
    if view.truncated {
        text.push_str("[diff cut at its source]\n");
    }
    total <= limit && !view.truncated
}

/// The `requirement` evidence: each stamped requirement as it was and as it is.
fn render_requirements(text: &mut String, spans: &mut Vec<String>, texts: &[StampedText]) {
    for requirement in texts {
        text.push_str(&format!("requirement {}\n", requirement.key));
        match &requirement.stamped_body {
            Some(body) => {
                text.push_str(&format!(
                    "  stamped at v{}: {body}\n",
                    requirement.stamped_version
                ));
                spans.push(body.clone());
            }
            None => text.push_str(&format!(
                "  stamped at v{}: not recorded\n",
                requirement.stamped_version
            )),
        }
        match (&requirement.current_body, requirement.current_version) {
            (Some(body), Some(version)) => {
                text.push_str(&format!("  now at v{version}: {body}\n"));
                spans.push(body.clone());
            }
            _ => text.push_str("  now: deleted\n"),
        }
    }
}

/// D6: the re-validation step's prompt, an internal fixed text around the pack.
///
/// Built in `assemble`'s shape, because the engine's recorder takes an [`AssembledPrompt`]: the
/// text is canonical, nothing is undigested (so `digest_text` is the text), the digest is its
/// `sha256`, and the record carries one `template` section holding the whole estimate. The record
/// names the template [`REVALIDATE_TEMPLATE`] at version 1, and its budget is the two caps
/// together.
#[must_use]
pub fn revalidation_prompt(pack: &RevalidationPack) -> AssembledPrompt {
    let text = canonical(&format!(
        "You are the re-validation step of a finished htui run. Some memory entries of this \
         project are suspect: a path they are about changed, a requirement they rest on moved, \
         or the prompts that showed them failed too often. Below is the evidence for each, one \
         block per entry, {labels}.\n\n\
         Decide, for each entry you can judge from its evidence, whether it still holds.\n\n\
         Answers:\n\
         - \"reconfirm\": the entry is still true as written.\n\
         - \"amend\": the entry is out of date and you can say what is true now; give the new \
         body.\n\
         - \"retire\": the entry is no longer true and has no replacement.\n\n\
         Rules:\n\
         - Answer only the entries the evidence lets you judge; leave the others out. Zero \
         answers is a valid answer.\n\
         - Answer each entry at most once, by its label.\n\
         - Every answer has a \"reason\" of at most {note} characters.\n\
         - An amend has a new \"body\" of at most {body} characters, and cites at least one \
         block with a verbatim quote of at least {quote} characters copied from that block's own \
         evidence (its quotes, its diff or its requirement texts), not from its label lines.\n\
         - An entry marked held belongs to a person: only a person may change it, so answer \
         reconfirm or leave it out.\n\
         - Call `document_write` once, with this JSON as the document body and nothing else:\n\
         {{\"answers\":[{{\"entry\":\"E1\",\"action\":\"reconfirm\",\"reason\":\"...\"}},\
         {{\"entry\":\"E2\",\"action\":\"amend\",\"reason\":\"...\",\"body\":\"...\",\
         \"evidence\":[{{\"block\":\"E2\",\"quote\":\"...\"}}]}},\
         {{\"entry\":\"E3\",\"action\":\"retire\",\"reason\":\"...\"}}]}}\n\n\
         <evidence>\n{pack}</evidence>\n",
        labels = match pack.blocks.len() {
            0 => "but no block fitted".to_owned(),
            1 => "labelled E1".to_owned(),
            count => format!("labelled E1 to E{count}"),
        },
        note = MEMORY_SUSPECT_NOTE_MAX,
        body = MEMORY_BODY_MAX,
        quote = REVALIDATE_QUOTE_MIN,
        pack = pack.text(),
    ));
    let estimator = TokenEstimator::DEFAULT;
    let tokens = estimator.estimate(&text);
    let budget = Budget {
        tokens: REVALIDATE_INPUT_TOKEN_CAP + REVALIDATE_OUTPUT_TOKEN_CAP,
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
    let mut notes = Vec::new();
    if pack.dropped > 0 {
        notes.push(format!(
            "revalidate: left out the last {} suspect entries to meet the \
             {MEMORY_REVALIDATE_CAP}-entry and {REVALIDATE_INPUT_TOKEN_CAP}-token caps",
            pack.dropped
        ));
    }
    if pack.diffs_cut {
        notes.push(format!(
            "revalidate: cut the diffs to meet the {REVALIDATE_INPUT_TOKEN_CAP}-token cap"
        ));
    }
    let trim = TrimRecord {
        v: TRIM_RECORD_VERSION,
        template: TemplateRecord {
            name: REVALIDATE_TEMPLATE.to_owned(),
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

/// One quote of an amend's evidence: a passage of one block of the pack. The engine maps the
/// block to the `revalidate` row's step when it writes the entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevalidationCitation {
    /// The block's label (`E<n>`), known to the pack.
    pub block: String,
    /// The quote, trimmed, found in the block's evidence, and scrubbed.
    pub quote: String,
}

/// One answer [`parse_revalidation`] kept, for one entry of the pack. The text is checked and
/// scrubbed; no answer says anything about who may act on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The entry still holds.
    Reconfirm {
        /// The entry.
        entry: MemoryEntryId,
        /// Its version when the pack was built: the compare-and-set token.
        version: i32,
        /// Why, at most [`MEMORY_SUSPECT_NOTE_MAX`] characters. It becomes the suspect note when
        /// the store declines a retire.
        reason: SuspectNote,
    },
    /// The entry is out of date; this body replaces it.
    Amend {
        /// The entry.
        entry: MemoryEntryId,
        /// Its version when the pack was built.
        version: i32,
        /// Why.
        reason: SuspectNote,
        /// The checked, scrubbed new body.
        body: MemoryBody,
        /// At least one citation, each naming a block of the pack.
        evidence: Vec<RevalidationCitation>,
    },
    /// The entry no longer holds.
    Retire {
        /// The entry.
        entry: MemoryEntryId,
        /// Its version when the pack was built.
        version: i32,
        /// Why.
        reason: SuspectNote,
    },
}

impl Answer {
    /// The entry the answer is about.
    #[must_use]
    pub const fn entry(&self) -> MemoryEntryId {
        match self {
            Self::Reconfirm { entry, .. }
            | Self::Amend { entry, .. }
            | Self::Retire { entry, .. } => *entry,
        }
    }

    /// The entry's version when the pack was built.
    #[must_use]
    pub const fn version(&self) -> i32 {
        match self {
            Self::Reconfirm { version, .. }
            | Self::Amend { version, .. }
            | Self::Retire { version, .. } => *version,
        }
    }

    /// The model's checked reason.
    #[must_use]
    pub const fn reason(&self) -> &SuspectNote {
        match self {
            Self::Reconfirm { reason, .. }
            | Self::Amend { reason, .. }
            | Self::Retire { reason, .. } => reason,
        }
    }
}

/// Why [`parse_revalidation`] dropped one answer. Never carries the answer's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropReason {
    /// The label names no block of the pack.
    UnknownEntry,
    /// An earlier answer kept for the same entry.
    DuplicateEntry,
    /// The action is not `reconfirm`, `amend` or `retire`.
    BadAction,
    /// [`SuspectNote::new`] refused the reason.
    Reason(MemoryTextError),
    /// An amend with no `body`.
    NoBody,
    /// [`MemoryBody::new`] refused the body.
    Body(MemoryTextError),
    /// An amend that cites nothing.
    NoEvidence,
    /// A citation names a block the pack does not hold.
    UnknownBlock,
    /// A trimmed quote is shorter than [`REVALIDATE_QUOTE_MIN`] characters.
    ShortQuote,
    /// A trimmed quote is not a substring of the block it cites.
    QuoteNotFound,
    /// The scrubber refused a quote.
    UnscrubbableQuote {
        /// The scrubber's rule.
        rule: &'static str,
    },
}

impl DropReason {
    /// The one spelling, for the item note.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::UnknownEntry => "unknown_entry",
            Self::DuplicateEntry => "duplicate_entry",
            Self::BadAction => "bad_action",
            Self::Reason(_) => "bad_reason",
            Self::NoBody => "no_body",
            Self::Body(_) => "bad_body",
            Self::NoEvidence => "no_evidence",
            Self::UnknownBlock => "unknown_block",
            Self::ShortQuote => "short_quote",
            Self::QuoteNotFound => "quote_not_found",
            Self::UnscrubbableQuote { .. } => "unscrubbable_quote",
        }
    }
}

/// What [`parse_revalidation`] made of an answer it accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevalidationOutput {
    /// The answers to act on, in answer order, at most one per entry.
    pub answers: Vec<Answer>,
    /// Each dropped answer's index in the answer, and why. Its entry stays suspect.
    pub dropped: Vec<(usize, DropReason)>,
}

/// Why [`parse_revalidation`] refused an answer whole. Never carries the answer's text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RevalidationRefusal {
    /// The answer is estimated over [`REVALIDATE_OUTPUT_TOKEN_CAP`].
    #[error("the re-validation answer is {tokens} tokens, over the {cap}-token cap")]
    TooLarge {
        /// The answer's `chars-v2` estimate.
        tokens: i64,
        /// [`REVALIDATE_OUTPUT_TOKEN_CAP`].
        cap: i64,
    },
    /// The answer is not JSON, not the expected shape, or names a field the shape lacks.
    #[error("the re-validation answer is not the expected JSON (line {line}, column {column})")]
    Malformed {
        /// serde's line, 1-based.
        line: usize,
        /// serde's column, 1-based.
        column: usize,
    },
}

/// The answer's shape: `{"answers":[…]}` and nothing else.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAnswers {
    answers: Vec<RawAnswer>,
}

/// One answer as written. `action` is a string so a bad action drops the answer rather than
/// refusing the whole.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAnswer {
    entry: String,
    action: String,
    reason: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    evidence: Vec<RawCitation>,
}

/// One citation as written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCitation {
    block: String,
    quote: String,
}

/// D7: checks the re-validation step's answer against the pack it was shown.
///
/// The answer is refused whole when it is estimated over [`REVALIDATE_OUTPUT_TOKEN_CAP`], or when
/// it does not parse as `{"answers":[{"entry","action","reason"[,"body","evidence"]}]}` (unknown
/// fields included). Otherwise each answer is kept or dropped with a [`DropReason`], in this
/// order: the entry label names a block; no earlier answer was kept for it (a dropped answer
/// takes no slot); the action is `reconfirm`, `amend` or `retire`; the reason is a
/// [`SuspectNote`] ([scrubbed](SuspectNote::new), fail-closed); and for an `amend` a body
/// [`MemoryBody::new`] accepts and at least one citation, each naming a block of the pack with a
/// trimmed quote of at least [`REVALIDATE_QUOTE_MIN`] characters found in one of that block's
/// evidence [`spans`](RevalidationBlock::spans), scrubbed. A `reconfirm` or `retire` ignores any
/// body and evidence. An entry whose answer is dropped, or that has none, stays suspect.
///
/// # Errors
/// [`RevalidationRefusal`] when the answer is refused whole.
pub fn parse_revalidation(
    body: &str,
    pack: &RevalidationPack,
    scrubber: &dyn Scrubber,
) -> Result<RevalidationOutput, RevalidationRefusal> {
    let tokens = TokenEstimator::DEFAULT.estimate(body);
    if tokens > REVALIDATE_OUTPUT_TOKEN_CAP {
        return Err(RevalidationRefusal::TooLarge {
            tokens,
            cap: REVALIDATE_OUTPUT_TOKEN_CAP,
        });
    }
    let raw: RawAnswers =
        serde_json::from_str(body).map_err(|error| RevalidationRefusal::Malformed {
            line: error.line(),
            column: error.column(),
        })?;
    let mut output = RevalidationOutput {
        answers: Vec::new(),
        dropped: Vec::new(),
    };
    let mut taken: BTreeSet<&str> = BTreeSet::new();
    for (index, answer) in raw.answers.into_iter().enumerate() {
        let label = pack.block(&answer.entry).map(|block| block.label.as_str());
        let checked = match label {
            None => Err(DropReason::UnknownEntry),
            Some(label) if taken.contains(label) => Err(DropReason::DuplicateEntry),
            Some(_) => check_answer(&answer, pack, scrubber),
        };
        match checked {
            Ok(kept) => {
                taken.extend(label);
                output.answers.push(kept);
            }
            Err(reason) => output.dropped.push((index, reason)),
        }
    }
    Ok(output)
}

/// One answer's checks past the label: action, reason, then an amend's body and evidence.
fn check_answer(
    answer: &RawAnswer,
    pack: &RevalidationPack,
    scrubber: &dyn Scrubber,
) -> Result<Answer, DropReason> {
    let block = pack.block(&answer.entry).ok_or(DropReason::UnknownEntry)?;
    let (entry, version) = (block.entry_id, block.version);
    let action = match answer.action.as_str() {
        action @ ("reconfirm" | "amend" | "retire") => action,
        _ => return Err(DropReason::BadAction),
    };
    let reason = SuspectNote::new(&answer.reason, scrubber).map_err(DropReason::Reason)?;
    match action {
        "reconfirm" => Ok(Answer::Reconfirm {
            entry,
            version,
            reason,
        }),
        "retire" => Ok(Answer::Retire {
            entry,
            version,
            reason,
        }),
        _ => {
            let raw_body = answer.body.as_deref().ok_or(DropReason::NoBody)?;
            let body = MemoryBody::new(raw_body, scrubber).map_err(DropReason::Body)?;
            if answer.evidence.is_empty() {
                return Err(DropReason::NoEvidence);
            }
            let evidence = answer
                .evidence
                .iter()
                .map(|citation| check_citation(citation, pack, scrubber))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Answer::Amend {
                entry,
                version,
                reason,
                body,
                evidence,
            })
        }
    }
}

/// One citation: a known block, a long enough quote found in one of its evidence spans (never in
/// its label lines), scrubbed.
fn check_citation(
    citation: &RawCitation,
    pack: &RevalidationPack,
    scrubber: &dyn Scrubber,
) -> Result<RevalidationCitation, DropReason> {
    let block = pack
        .block(&citation.block)
        .ok_or(DropReason::UnknownBlock)?;
    let quote = citation.quote.trim();
    if quote.chars().count() < REVALIDATE_QUOTE_MIN {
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
    Ok(RevalidationCitation {
        block: block.label.clone(),
        quote,
    })
}
