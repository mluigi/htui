//! The agent's workspace reads (MOD-112 M1): what `item_query` and `item_read` answer.
//!
//! The assembly behind the read tools, generic over [`WorkerStore`] and free of MCP types, so
//! MOD-136's coordinator (its own reads, below its projects, are [`coordinator`]) and M2's
//! document and requirement reads share it. Every read is bounded
//! by a [`ReadReach`] the host resolves per call ([`WorkerStore::read_reach`]): a key outside it
//! reads exactly like a missing one (plan D6), and a linked item outside it is the prompt's
//! `R-PRM-2` stub ([`stub_line`]). Everything returned goes through [`scrub_read`] (plan D10),
//! which withholds an unmaskable leaf rather than refusing the read.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;

use crate::model::link::{ArtifactLinkKind, LinkGraph, LinkKind};
use crate::model::{
    DocumentHead, Draft, DraftStatus, GateOutcome, Item, ItemFilter, ItemId, ItemKind, ItemState,
    Note, ProjectId, ReadReach, Repo, RequirementDraftOp, RequirementId, Resolution, RunId,
    RunKind, RunMode, RunStatus, RunStepSummary, RunSummary, Status, StatusRequest,
    StatusRequestId, StepId, StepStatus, StoredRequirementDraft, VerifyOutcome,
};
use crate::prompt::render::{one_line_title, stub_line};
use crate::scrub::{Scrubber, Unmasked};
use crate::store::{DraftStore, StoreError, WorkerStore};

pub mod coordinator;
pub mod document;
pub mod requirement;
pub mod requirement_propose;
pub mod transcript;

/// `item_query`'s page size when the caller names none.
pub const ITEM_QUERY_LIMIT_DEFAULT: u8 = 20;
/// `item_query`'s largest page size.
pub const ITEM_QUERY_LIMIT_MAX: u8 = 50;
/// The bytes of an item body `item_read` returns, counted as JSON writes them (an escaped
/// newline is 2); a longer body is cut on a char boundary.
pub const ITEM_BODY_BYTES: usize = 12 * 1024;
/// The notes one `item_read` page holds at most.
pub const NOTES_PAGE: usize = 10;
/// The note body bytes, as JSON writes them, one `item_read` page holds at most (its first note
/// is cut to fit).
pub const NOTES_BYTES: usize = 16 * 1024;
/// The runs one `item_read` page holds at most.
pub const RUNS_PAGE: usize = 3;
/// The bytes, as JSON writes them, of a run's `failure` and a step's `gate_note` `item_read`
/// returns.
pub const RUN_TEXT_BYTES: usize = 1024;
/// What a read's whole answer serialises under. Past it `item_read` sheds list entries from the
/// end and marks each list it cut ([`ItemView`], [`RunView`]); `requirement_read` sheds its
/// citations, then its refinements.
pub const READ_BUDGET: usize = 48 * 1024;

/// Why a read answers nothing. The read tools map each to its refusal prefix.
#[derive(Debug, thiserror::Error)]
pub enum ReadRefusal {
    /// A key or project outside the reach, or missing: the two read alike (plan D6).
    #[error("out of scope: {0}")]
    OutOfScope(String),
    /// An argument the read cannot take.
    #[error("invalid arguments: {0}")]
    Invalid(String),
    /// The store failed.
    #[error("store unavailable: {0}")]
    Store(#[from] StoreError),
}

/// `item_query`'s arguments, decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemQuery {
    /// A literal, case-insensitive substring of a key, title or body; blank is refused.
    pub text: Option<String>,
    /// Keep items whose stored status is one of these.
    pub statuses: Option<Vec<Status>>,
    /// A project slug of the reach (a scope row's is `@ws`) to narrow to.
    pub project: Option<String>,
    /// The page size, 1 to [`ITEM_QUERY_LIMIT_MAX`].
    pub limit: u8,
    /// A previous page's `next_cursor`.
    pub cursor: Option<String>,
}

/// One page of `item_query`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemPage {
    /// The page's items, in store order (reach order, key prefix, key number).
    pub items: Vec<ItemRow>,
    /// How many items match, over every page.
    pub total: usize,
    /// The cursor of the next page, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// One item of an [`ItemPage`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemRow {
    /// The canonical key: bare in the home project, else `slug:KEY`.
    pub key: String,
    /// The title on one line, cut at 100 bytes.
    pub title: String,
    /// The derived display state.
    pub state: ItemState,
    /// The item's project slug.
    pub project: String,
}

/// What `item_read` answers: the whole item, or one more page of its notes or runs.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ItemRead {
    /// No cursor: the whole item, boxed: it is many times the size of a page.
    Whole(Box<ItemView>),
    /// A `notes:` cursor.
    Notes(NotesPage),
    /// A `runs:` cursor.
    Runs(RunsPage),
}

/// The whole item, in plan D8's field order.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemView {
    /// The canonical key.
    pub key: String,
    /// The item's project slug.
    pub project: String,
    /// `item.title`; cut only when nothing else is left to shed to stay within [`READ_BUDGET`].
    pub title: String,
    /// Whether `title` was cut.
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub title_truncated: bool,
    /// `item.status`.
    pub status: Status,
    /// The derived display state, from the latest run and its landing.
    pub state: ItemState,
    /// `item.resolution`, set on a closed item.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
    /// `item.body`, cut at [`ITEM_BODY_BYTES`].
    pub body: String,
    /// Whether `body` was cut.
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub body_truncated: bool,
    /// The item's live links, both directions.
    pub links: Vec<LinkView>,
    /// Whether links were shed from the end of `links` to stay within [`READ_BUDGET`].
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub links_truncated: bool,
    /// The item's live links to documents.
    pub document_links: Vec<DocumentLinkView>,
    /// Whether links were shed from the end of `document_links` to stay within [`READ_BUDGET`].
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub document_links_truncated: bool,
    /// The item's documents, one entry per kind, kinds by bytes.
    pub documents: Vec<DocumentKindView>,
    /// Whether kinds were shed from the end of `documents` to stay within [`READ_BUDGET`].
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub documents_truncated: bool,
    /// The newest notes; past [`READ_BUDGET`] the page ends early and `notes_next` pages on.
    pub notes: Vec<NoteView>,
    /// The cursor of the next notes page, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes_next: Option<String>,
    /// The newest runs.
    pub runs: Vec<RunView>,
    /// The cursor of the next runs page, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runs_next: Option<String>,
    /// The drafts the reading session's own run proposed, by number (MOD-112 M5 D10); empty,
    /// and absent, for any other reader.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub drafts: Vec<DraftView>,
    /// Whether drafts were shed from the end of `drafts` to stay within [`READ_BUDGET`] (review
    /// R1 L6).
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub drafts_truncated: bool,
    /// The accepted draft that minted the item, for every reader (MOD-112 M5 D10, ANA-36 §7.4
    /// rule 3).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_draft: Option<FromDraftView>,
    /// The requirement drafts the reading session's own run proposed, by number (MOD-118 M4 D10);
    /// empty, and absent, for any other reader. No other session reads a requirement draft
    /// (`R-ID-6`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub requirement_drafts: Vec<RequirementDraftView>,
    /// Whether requirement drafts were shed from the end of `requirement_drafts` to stay within
    /// [`READ_BUDGET`]; they go before `drafts` do.
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub requirement_drafts_truncated: bool,
    /// The status requests the reading session's own run proposed, by `(created_at, id)`
    /// (MOD-154 D5); empty, and absent, for any other reader. No other session reads a status
    /// request (`R-ID-6`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub status_requests: Vec<StatusRequestView>,
    /// Whether status requests were shed from the end of `status_requests` to stay within
    /// [`READ_BUDGET`]; they go before `requirement_drafts` do.
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub status_requests_truncated: bool,
}

/// One status request of the reading session's own run (MOD-154 D5).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StatusRequestView {
    /// `status_request.id`.
    pub request_id: StatusRequestId,
    /// `status_request.requested_status`.
    pub requested_status: Status,
    /// `status_request.resolution`, set when `requested_status` is `closed` with a resolution.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
    /// `status_request.status`.
    pub status: DraftStatus,
    /// The rejection's reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The proposing step, as a note's author reads (`R-ID-6`).
    pub author: Author,
}

/// One draft of the reading session's own run (MOD-112 M5 D10).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DraftView {
    /// The draft's reference, `draft:7`.
    pub draft: String,
    /// The target project's slug: the reach's, else the store's.
    pub project: String,
    /// The proposed kind's prefix; absent once the kind is deleted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// `item_draft.title`.
    pub title: String,
    /// `item_draft.status`.
    pub status: DraftStatus,
    /// The minted item's canonical key, once accepted; `slug:KEY` outside the reach.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// The rejection's reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The proposing step, as a note's author reads (`R-ID-6`).
    pub author: Author,
}

/// One requirement draft of the reading session's own run (MOD-118 M4 D10): what the agent
/// proposed, by its `why` and not its body (the agent wrote both), and what became of it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RequirementDraftView {
    /// The draft's reference, `draft:9`.
    pub draft: String,
    /// `new`, `amend`, `withdraw` or `split`.
    pub kind: RequirementDraftOp,
    /// The slug of the project or scope row the draft is about: the reach's, else the store's.
    pub scope: String,
    /// The requirement an `amend`, `withdraw` or `split` is about: canonical in the reach, else
    /// `slug:KEY`; absent once that requirement is gone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The version an `amend` or `withdraw` was proposed against.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<i32>,
    /// `requirement_draft.status`.
    pub status: DraftStatus,
    /// The keys an accepted `new` or `split` minted, in part order, canonical as `key` is; a part
    /// a person dropped has none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<String>,
    /// The version an accepted `amend` or `withdraw` wrote.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_written: Option<i32>,
    /// The rejection's reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The proposing step, as a note's author reads (`R-ID-6`).
    pub author: Author,
}

/// The accepted draft an item was minted from (MOD-112 M5 D10).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FromDraftView {
    /// The draft's reference, `draft:7`.
    pub draft: String,
    /// The step that proposed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposed_by_step: Option<StepId>,
    /// When a person accepted it.
    pub accepted_at: DateTime<Utc>,
}

/// One more page of an item's notes.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NotesPage {
    /// The canonical key.
    pub key: String,
    /// The notes after the cursor.
    pub notes: Vec<NoteView>,
    /// The cursor of the next page, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes_next: Option<String>,
}

/// One more page of an item's runs.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunsPage {
    /// The canonical key.
    pub key: String,
    /// The runs after the cursor.
    pub runs: Vec<RunView>,
    /// The cursor of the next page, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runs_next: Option<String>,
}

/// Who wrote a note or a document (`R-ID-6`). No person name: the session reads no user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum Author {
    /// Written by hand.
    Person,
    /// Written by an agent's step; the step's phase, attempt and agent when it is one of the
    /// item's runs' steps.
    Agent {
        /// `run_step.phase_name`.
        #[serde(skip_serializing_if = "Option::is_none")]
        phase: Option<String>,
        /// `run_step.attempt`.
        #[serde(skip_serializing_if = "Option::is_none")]
        attempt: Option<i32>,
        /// `agent.name` of the step's agent.
        #[serde(skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
    },
}

/// Which way a link runs from the item read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// The item read is the link's `from`.
    Out,
    /// The item read is the link's `to`.
    In,
}

/// One live link of the item read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum LinkView {
    /// The other end is in reach.
    InReach {
        /// Which way the link runs.
        direction: Direction,
        /// `item_link.kind`.
        kind: LinkKind,
        /// The other end's canonical key.
        key: String,
        /// The other end's title on one line.
        title: String,
        /// The other end's derived display state.
        state: ItemState,
    },
    /// The other end is out of reach: the prompt's `R-PRM-2` stub line.
    Stub {
        /// Which way the link runs.
        direction: Direction,
        /// `item_link.kind`.
        kind: LinkKind,
        /// [`stub_line`] of the other end.
        stub: String,
    },
}

/// One live link of the item read to a document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocumentLinkView {
    /// `item_artifact_link.kind`.
    pub kind: ArtifactLinkKind,
    /// The document's owner: an item's canonical key, or a project slug.
    pub owner: String,
    /// `document.kind`.
    pub doc_kind: String,
    /// The pinned version.
    pub version: i32,
    /// The latest version of the same owner and kind.
    pub latest: i32,
    /// The pinned version's title, only when the owner is in reach.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// One kind of the item's documents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocumentKindView {
    /// `document.kind`.
    pub kind: String,
    /// The latest version.
    pub latest_version: i32,
    /// The latest version's title.
    pub title: String,
    /// How many versions the kind has.
    pub versions: usize,
    /// Who wrote the latest version.
    pub author: Author,
}

/// One note of the item read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NoteView {
    /// `item_note.created_at`.
    pub at: DateTime<Utc>,
    /// Who wrote it.
    pub author: Author,
    /// `item_note.body`, cut to the page's byte budget when it is the page's first.
    pub body: String,
    /// Whether `body` was cut.
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub truncated: bool,
}

/// One run of the item read.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunView {
    /// `run.status`.
    pub status: RunStatus,
    /// `run.kind`.
    pub kind: RunKind,
    /// `run.mode`.
    pub mode: RunMode,
    /// `run.queued_at`.
    pub queued_at: DateTime<Utc>,
    /// `run.finished_at`.
    pub finished_at: Option<DateTime<Utc>>,
    /// `run.failure`, cut at [`RUN_TEXT_BYTES`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
    /// The run's steps, by `(position, attempt, fanout_index)`.
    pub steps: Vec<StepView>,
    /// Whether steps were shed from the end of `steps` to stay within [`READ_BUDGET`].
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub steps_truncated: bool,
}

/// One step of a [`RunView`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepView {
    /// `run_step.id`: what `transcript_read` names a step by (MOD-112 M2 D10).
    pub id: StepId,
    /// `run_step.phase_name`.
    pub phase: String,
    /// `run_step.attempt`.
    pub attempt: i32,
    /// `run_step.fanout_index`.
    pub fanout: i32,
    /// `run_step.status`.
    pub status: StepStatus,
    /// `run_step.gate_outcome`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gate_outcome: Option<GateOutcome>,
    /// `run_step.gate_note`, cut at [`RUN_TEXT_BYTES`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gate_note: Option<String>,
    /// `run_step.verify_outcome`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verify_outcome: Option<VerifyOutcome>,
    /// `run_step.exit_code`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// `agent.name` of the step's agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The step's before and after commits, one per repository.
    pub commits: Vec<CommitView>,
}

/// One `run_step_commit` of a [`StepView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommitView {
    /// `repo.name`.
    pub repo: String,
    /// `run_step_commit.before_hash`.
    pub before: String,
    /// `run_step_commit.after_hash`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// The refusal of a key the reach does not hold, or no item has: the two read alike (plan D6).
fn out_of_scope(key: &str) -> ReadRefusal {
    ReadRefusal::OutOfScope(format!("{key} is not an item of this workspace"))
}

/// The refusal of a cursor this read did not hand out.
fn unknown_cursor() -> ReadRefusal {
    ReadRefusal::Invalid("unknown cursor".to_owned())
}

/// The offset a `q:<offset>` cursor names: `None` is the first page (MOD-112 M2 D3). A cursor is
/// not bound to the query that handed it out: it pages whatever query it comes with from its
/// offset.
///
/// # Errors
///
/// [`ReadRefusal::Invalid`] (`unknown cursor`) for anything but `q:` and ASCII digits.
fn offset_cursor(cursor: Option<&str>) -> Result<usize, ReadRefusal> {
    match cursor {
        None => Ok(0),
        Some(cursor) => cursor
            .strip_prefix("q:")
            .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|digits| digits.parse::<usize>().ok())
            .ok_or_else(unknown_cursor),
    }
}

/// The refusal of a text filter holding a NUL: Postgres fails it as a parameter (`22021`), so
/// neither store is asked.
fn refuse_nul(text: Option<&str>) -> Result<(), ReadRefusal> {
    match text {
        Some(text) if text.contains('\0') => {
            Err(ReadRefusal::Invalid("text may not contain NUL".to_owned()))
        }
        _ => Ok(()),
    }
}

/// The bytes `c` takes inside a JSON string as `serde_json` writes it: `"`, `\\` and the short
/// escapes are 2, any other control char 6 (`\u0001`), the rest its UTF-8 length.
const fn json_char_len(c: char) -> usize {
    match c {
        '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        '\0'..='\u{1f}' => 6,
        c => c.len_utf8(),
    }
}

/// The bytes `text` takes inside a JSON string, its quotes not counted.
pub(crate) fn json_text_len(text: &str) -> usize {
    text.chars().map(json_char_len).sum()
}

/// `text` cut on a char boundary to at most `max` bytes as JSON writes it ([`json_text_len`]),
/// and whether it was cut. A cut inside a token run backs off per [`token_safe_end`], so the
/// dropped tail never leaves a credential's first characters behind (MOD-112 M2 R1).
fn cut(text: &str, max: usize) -> (String, bool) {
    let mut used = 0;
    for (at, c) in text.char_indices() {
        used += json_char_len(c);
        if used > max {
            return (text[..token_safe_end(text, at)].to_owned(), true);
        }
    }
    (text.to_owned(), false)
}

/// The bytes on each side of a `document_read` page edge outside a token run checked for a split
/// known secret or credential, and the bytes a cut inside a token run that holds no credential
/// backs off at most: past every bounded pattern rule's shortest match. It bounds nothing inside
/// a token run that holds one (`jwt`'s first two segments are unbounded, `scrub.rs`): such a cut
/// drops the whole run, and an edge inside a run is checked over the whole run (MOD-112 M3 R1).
pub(crate) const TOKEN_BACK_OFF: usize = 256;

/// Whether `byte` can be part of a credential: `[A-Za-z0-9_.-]`, every pattern rule's charset
/// (`scrub::PATTERN_RULES`).
pub(crate) const fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-')
}

/// Whether `at` (a char boundary of `text`) falls inside a token run: a token byte on each side.
pub(crate) fn mid_token(text: &str, at: usize) -> bool {
    let bytes = text.as_bytes();
    at > 0 && at < bytes.len() && is_token_byte(bytes[at - 1]) && is_token_byte(bytes[at])
}

/// Where the token run `at` (a char boundary of `text`) falls inside begins: `at` when it falls
/// inside none ([`mid_token`]). Every byte from the answer to `at` is ASCII.
pub(crate) fn token_run_start(text: &str, at: usize) -> usize {
    if !mid_token(text, at) {
        return at;
    }
    text.as_bytes()[..at]
        .iter()
        .rposition(|byte| !is_token_byte(*byte))
        .map_or(0, |stop| stop + 1)
}

/// Where the token run `at` (a char boundary of `text`) falls inside ends, the text's end at the
/// most: `at` when it falls inside none (no token byte on one side). Every byte from `at` to the
/// answer is ASCII, so it is a char boundary (MOD-112 M3 R1: the text a credential check of a cut
/// reads).
#[must_use]
pub fn token_run_end(text: &str, at: usize) -> usize {
    if !mid_token(text, at) {
        return at;
    }
    text.as_bytes()[at..]
        .iter()
        .position(|byte| !is_token_byte(*byte))
        .map_or(text.len(), |stop| at + stop)
}

/// Where a cut of `text` at `end` (a char boundary) keeps nothing of the token run it lands in
/// that could be a credential: `end` outside a run, else the run's start when it is at most
/// `TOKEN_BACK_OFF` (256) bytes back or when the whole run (both sides of `end`) holds a
/// credential by the pattern rules (MOD-112 M3 R1: a JWT has no length bound), else
/// `TOKEN_BACK_OFF` bytes back. Every byte past the answer is ASCII, so it is a char boundary.
/// Shared by `htui-store`'s index cut.
#[must_use]
pub fn token_safe_end(text: &str, end: usize) -> usize {
    let start = token_run_start(text, end);
    if end - start <= TOKEN_BACK_OFF || holds_credential(&text[start..token_run_end(text, end)]) {
        return start;
    }
    end - TOKEN_BACK_OFF
}

/// Whether the pattern rules of a [`MinimalScrubber`](crate::scrub::MinimalScrubber) with no
/// known secret find a credential in `text`.
fn holds_credential(text: &str) -> bool {
    let mut value = Value::String(text.to_owned());
    crate::scrub::MinimalScrubber::new(Vec::<String>::new())
        .scrub(&mut value)
        .is_err()
}

/// The bytes `answer` serialises to; one that cannot serialise counts as past any budget.
fn json_len<T: Serialize + ?Sized>(answer: &T) -> usize {
    serde_json::to_vec(answer).map_or(usize::MAX, |bytes| bytes.len())
}

/// Brings `answer` within [`READ_BUDGET`]: while it serialises past it, `shed` takes about the
/// bytes over (the argument) from it, answering `false` once it has nothing left to take.
fn fit<T: Serialize>(answer: &mut T, mut shed: impl FnMut(&mut T, usize) -> bool) {
    loop {
        let over = json_len(answer).saturating_sub(READ_BUDGET);
        if over == 0 || !shed(answer, over) {
            return;
        }
    }
}

/// Pops entries from the end of `list`, keeping its first `keep`, until about `over` bytes are
/// gone; whether any went.
fn shed_tail<T: Serialize>(list: &mut Vec<T>, keep: usize, over: usize) -> bool {
    let mut gone = 0;
    let mut popped = false;
    while gone < over && list.len() > keep {
        let Some(last) = list.pop() else { break };
        // The entry and the comma before it.
        gone = gone.saturating_add(json_len(&last)).saturating_add(1);
        popped = true;
    }
    popped
}

/// Sheds about `over` bytes of steps from the last run of `runs` that has any, and marks it;
/// whether any went.
fn shed_steps(runs: &mut [RunView], over: usize) -> bool {
    let Some(run) = runs.iter_mut().rev().find(|run| !run.steps.is_empty()) else {
        return false;
    };
    run.steps_truncated |= shed_tail(&mut run.steps, 0, over);
    true
}

/// [`fit`] for a page of runs: steps go from the last run back.
fn fit_runs_page(page: &mut RunsPage) {
    fit(page, |page, over| shed_steps(&mut page.runs, over));
}

/// [`fit`] for the whole item, one list a pass: links, document links, steps of the last run
/// back, the own run's status requests, its requirement drafts, then its drafts, from the end
/// (review R1 L6), notes past the first (`notes_next`
/// names the last kept; `notes` is the page's source, newest first), document kinds; and last
/// the title, the one text with no cap of its own.
fn fit_item(view: &mut ItemView, notes: &[Note]) {
    fit(view, |view, over| {
        if shed_tail(&mut view.links, 0, over) {
            view.links_truncated = true;
            return true;
        }
        if shed_tail(&mut view.document_links, 0, over) {
            view.document_links_truncated = true;
            return true;
        }
        if shed_steps(&mut view.runs, over) {
            return true;
        }
        if shed_tail(&mut view.status_requests, 0, over) {
            view.status_requests_truncated = true;
            return true;
        }
        if shed_tail(&mut view.requirement_drafts, 0, over) {
            view.requirement_drafts_truncated = true;
            return true;
        }
        if shed_tail(&mut view.drafts, 0, over) {
            view.drafts_truncated = true;
            return true;
        }
        if shed_tail(&mut view.notes, 1, over) {
            view.notes_next = notes
                .get(view.notes.len().saturating_sub(1))
                .map(|note| format!("notes:{}", note.id));
            return true;
        }
        if shed_tail(&mut view.documents, 0, over) {
            view.documents_truncated = true;
            return true;
        }
        let room = json_text_len(&view.title).saturating_sub(over);
        let (title, was_cut) = cut(&view.title, room);
        view.title = title;
        view.title_truncated |= was_cut;
        was_cut
    });
}

/// Resolves `key` (`KEY` in the reach's home, `slug:KEY` or `@ws:KEY`) to an item of the reach
/// (plan D6).
///
/// # Errors
/// [`ReadRefusal::OutOfScope`] when no item has the key or its project is outside the reach, in
/// the same words; [`ReadRefusal::Store`] when a read fails.
pub async fn resolve_key<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    key: &str,
) -> Result<Item, ReadRefusal> {
    let Some(id) = store.item_by_key(reach.home, key).await? else {
        return Err(out_of_scope(key));
    };
    match store.item(id).await? {
        Some(item) if reach.contains(item.project_id) => Ok(item),
        _ => Err(out_of_scope(key)),
    }
}

/// One page of the reach's items (plan D7): by status, project and literal text in a key, title
/// or body, in store order, paged by count with a `q:<offset>` cursor.
///
/// # Errors
/// [`ReadRefusal::Invalid`] for blank text or text holding a NUL, a limit outside 1 to
/// [`ITEM_QUERY_LIMIT_MAX`] or a cursor that is not `q:<offset>`; [`ReadRefusal::OutOfScope`] for
/// a project slug outside the reach; [`ReadRefusal::Store`] when a read fails.
pub async fn item_query<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    query: &ItemQuery,
) -> Result<ItemPage, ReadRefusal> {
    let text = match query.text.as_deref().map(str::trim) {
        Some("") => return Err(ReadRefusal::Invalid("text is empty".to_owned())),
        other => other,
    };
    refuse_nul(text)?;
    if !(1..=ITEM_QUERY_LIMIT_MAX).contains(&query.limit) {
        return Err(ReadRefusal::Invalid(format!(
            "limit is 1 to {ITEM_QUERY_LIMIT_MAX}"
        )));
    }
    let offset = offset_cursor(query.cursor.as_deref())?;
    let projects = match query.project.as_deref() {
        None => reach.project_ids(),
        Some(slug) => match reach.projects.iter().find(|known| known.slug == slug) {
            Some(known) => vec![known.id],
            None => {
                return Err(ReadRefusal::OutOfScope(format!(
                    "project {slug} is not in this workspace"
                )));
            }
        },
    };
    let filter = ItemFilter {
        statuses: query.statuses.clone(),
        project_ids: Some(projects.clone()),
        ..ItemFilter::default()
    };
    let mut rows = store.items(&reach.scope(), &filter).await?;
    if let Some(text) = text {
        let matches: HashSet<ItemId> = store
            .item_text_matches(&projects, text)
            .await?
            .into_iter()
            .collect();
        rows.retain(|row| matches.contains(&row.id));
    }
    let total = rows.len();
    let limit = usize::from(query.limit);
    let items = rows
        .iter()
        .skip(offset)
        .take(limit)
        .map(|row| {
            let slug = reach.slug(row.project_id).unwrap_or_default();
            ItemRow {
                key: reach.canonical_key(row.project_id, slug, &row.key),
                title: one_line_title(&row.title),
                state: row.state(),
                project: slug.to_owned(),
            }
        })
        .collect();
    let end = offset.saturating_add(limit);
    Ok(ItemPage {
        items,
        total,
        next_cursor: (end < total).then(|| format!("q:{end}")),
    })
}

/// The item `item` of the reach (plan D8): whole without a cursor, else the page of notes
/// (`notes:<NoteId>`) or runs (`runs:<RunId>`) after the entry the cursor names, each within
/// [`READ_BUDGET`]. The caller resolves the key first ([`resolve_key`]). [`item_read_for`] with
/// no run of the reader's own: no drafts are listed.
///
/// # Errors
/// [`ReadRefusal::OutOfScope`] when no item has the id or it is outside the reach;
/// [`ReadRefusal::Invalid`] for a cursor naming no entry of this item; [`ReadRefusal::Store`]
/// when a read fails.
pub async fn item_read<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    item: ItemId,
    cursor: Option<&str>,
) -> Result<ItemRead, ReadRefusal> {
    item_read_for(store, reach, item, cursor, None).await
}

/// [`item_read`] by a session of `own_run` (MOD-112 M5 D10): the whole item also lists that
/// run's drafts ([`ItemView::drafts`]). `own_run` is the session's run, never an argument, and
/// the caller passes it only when `item` is the session's item, so no other run's session sees
/// a pending draft. Cursor pages carry no drafts.
///
/// # Errors
/// As [`item_read`].
pub async fn item_read_for<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    item: ItemId,
    cursor: Option<&str>,
    own_run: Option<RunId>,
) -> Result<ItemRead, ReadRefusal> {
    let Some(row) = store.item(item).await? else {
        return Err(out_of_scope(&item.to_string()));
    };
    let Some(slug) = reach.slug(row.project_id) else {
        return Err(out_of_scope(&row.key));
    };
    let key = reach.canonical_key(row.project_id, slug, &row.key);
    match cursor {
        None => whole_item(store, reach, row, key, slug.to_owned(), own_run).await,
        Some(cursor) => {
            if let Some(after) = cursor.strip_prefix("notes:") {
                let runs = store.runs(item).await?;
                let steps = steps_of(&runs);
                let notes = newest_notes(store.notes(item).await?);
                let start = notes
                    .iter()
                    .position(|note| note.id.to_string() == after)
                    .ok_or_else(unknown_cursor)?
                    + 1;
                let (notes, notes_next) = notes_page(&notes, start, &steps);
                Ok(ItemRead::Notes(NotesPage {
                    key,
                    notes,
                    notes_next,
                }))
            } else if let Some(after) = cursor.strip_prefix("runs:") {
                let runs = store.runs(item).await?;
                let start = runs
                    .iter()
                    .position(|run| run.id.to_string() == after)
                    .ok_or_else(unknown_cursor)?
                    + 1;
                let repos = store.repos_with_archived(row.project_id).await?;
                let (runs, runs_next) = runs_page(store, &runs, start, &repos).await?;
                let mut page = RunsPage {
                    key,
                    runs,
                    runs_next,
                };
                fit_runs_page(&mut page);
                Ok(ItemRead::Runs(page))
            } else {
                Err(unknown_cursor())
            }
        }
    }
}

/// [`item_read_for`] without a cursor.
async fn whole_item<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    item: Item,
    key: String,
    project: String,
    own_run: Option<RunId>,
) -> Result<ItemRead, ReadRefusal> {
    let graph = store.links(item.id, 1).await?;
    let documents = store.documents(item.id).await?;
    let all_notes = newest_notes(store.notes(item.id).await?);
    let runs = store.runs(item.id).await?;
    let repos = store.repos_with_archived(item.project_id).await?;
    let steps = steps_of(&runs);

    let state = graph
        .node(item.id)
        .map_or_else(|| ItemState::of(item.status, None), |root| root.state());
    let (body, body_truncated) = cut(&item.body, ITEM_BODY_BYTES);
    let (notes, notes_next) = notes_page(&all_notes, 0, &steps);
    let drafts = match own_run {
        Some(run) => draft_views(store, reach, run, &steps).await?,
        None => Vec::new(),
    };
    let requirement_drafts = match own_run {
        Some(run) => requirement_draft_views(store, reach, run, &steps).await?,
        None => Vec::new(),
    };
    let status_requests = match own_run {
        Some(run) => status_request_views(store, run, &steps).await?,
        None => Vec::new(),
    };
    let from_draft = DraftStore::draft_of_item(store, item.id)
        .await?
        .and_then(|draft| {
            Some(FromDraftView {
                draft: draft.reference().to_string(),
                proposed_by_step: draft.step_id,
                accepted_at: draft.decided_at?,
            })
        });
    let (runs, runs_next) = runs_page(store, &runs, 0, &repos).await?;
    let mut view = ItemView {
        key,
        project,
        title: item.title,
        title_truncated: false,
        status: item.status,
        state,
        resolution: item.resolution,
        body,
        body_truncated,
        links: link_views(reach, &graph),
        links_truncated: false,
        document_links: document_link_views(reach, &graph),
        document_links_truncated: false,
        documents: document_kinds(&documents, &steps),
        documents_truncated: false,
        notes,
        notes_next,
        runs,
        runs_next,
        drafts,
        drafts_truncated: false,
        from_draft,
        requirement_drafts,
        requirement_drafts_truncated: false,
        status_requests,
        status_requests_truncated: false,
    };
    fit_item(&mut view, &all_notes);
    Ok(ItemRead::Whole(Box::new(view)))
}

/// The status requests of `run`, by `(created_at, id)`, each with its proposing step as author
/// (MOD-154 D5).
async fn status_request_views<S: WorkerStore>(
    store: &S,
    run: RunId,
    steps: &HashMap<StepId, &RunStepSummary>,
) -> Result<Vec<StatusRequestView>, ReadRefusal> {
    let requests: Vec<StatusRequest> = DraftStore::run_status_requests(store, run).await?;
    let mut views = Vec::with_capacity(requests.len());
    for req in requests {
        let author = match req.step_id {
            Some(step) => author(Some(step), steps),
            None => Author::Agent {
                phase: None,
                attempt: None,
                agent: None,
            },
        };
        views.push(StatusRequestView {
            request_id: req.id,
            requested_status: req.requested_status,
            resolution: req.resolution,
            status: req.status,
            reason: req.decision_reason,
            author,
        });
    }
    Ok(views)
}

/// The drafts of `run`, by number, each with its target's slug and kind prefix, its minted item's
/// key and its proposing step as author (MOD-112 M5 D10).
async fn draft_views<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    run: RunId,
    steps: &HashMap<StepId, &RunStepSummary>,
) -> Result<Vec<DraftView>, ReadRefusal> {
    let drafts: Vec<Draft> = DraftStore::run_drafts(store, run).await?;
    let mut kinds: HashMap<ProjectId, Vec<ItemKind>> = HashMap::new();
    let mut slugs: HashMap<ProjectId, String> = HashMap::new();
    let mut views = Vec::with_capacity(drafts.len());
    for draft in drafts {
        if let Entry::Vacant(slot) = kinds.entry(draft.project_id) {
            slot.insert(store.item_kinds(draft.project_id).await?);
        }
        let kind = draft.kind_id.and_then(|id| {
            kinds
                .get(&draft.project_id)
                .and_then(|known| known.iter().find(|kind| kind.id == id))
                .map(|kind| kind.prefix.clone())
        });
        let project = slug_of(store, reach, &mut slugs, draft.project_id).await?;
        let item = match draft.item_id {
            Some(id) => match store.item(id).await? {
                Some(item) => {
                    let slug = slug_of(store, reach, &mut slugs, item.project_id).await?;
                    Some(reach.canonical_key(item.project_id, &slug, &item.key))
                }
                None => None,
            },
            None => None,
        };
        let author = match draft.step_id {
            Some(step) => author(Some(step), steps),
            None => Author::Agent {
                phase: None,
                attempt: None,
                agent: None,
            },
        };
        views.push(DraftView {
            draft: draft.reference().to_string(),
            project,
            kind,
            title: draft.title,
            status: draft.status,
            item,
            reason: draft.reason,
            author,
        });
    }
    Ok(views)
}

/// The requirement drafts of `run`, by number, each with its scope's slug, its target's key, its
/// minted keys and its proposing step as author (MOD-118 M4 D10).
async fn requirement_draft_views<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    run: RunId,
    steps: &HashMap<StepId, &RunStepSummary>,
) -> Result<Vec<RequirementDraftView>, ReadRefusal> {
    let drafts: Vec<StoredRequirementDraft> =
        DraftStore::run_requirement_drafts(store, run).await?;
    let mut slugs: HashMap<ProjectId, String> = HashMap::new();
    let mut views = Vec::with_capacity(drafts.len());
    for draft in drafts {
        let scope = slug_of(store, reach, &mut slugs, draft.project_id).await?;
        let key = match (draft.op, draft.target_id) {
            (
                RequirementDraftOp::Amend
                | RequirementDraftOp::Withdraw
                | RequirementDraftOp::Split,
                Some(target),
            ) => requirement_key(store, reach, &mut slugs, target).await?,
            _ => None,
        };
        let mut keys = Vec::new();
        for minted in draft.parts.iter().filter_map(|part| part.minted_id) {
            keys.extend(requirement_key(store, reach, &mut slugs, minted).await?);
        }
        let author = match draft.step_id {
            Some(step) => author(Some(step), steps),
            None => Author::Agent {
                phase: None,
                attempt: None,
                agent: None,
            },
        };
        views.push(RequirementDraftView {
            draft: draft.reference().to_string(),
            kind: draft.op,
            scope,
            key,
            version: draft.base_version,
            status: draft.status,
            keys,
            version_written: draft.applied_version,
            reason: draft.reason,
            author,
        });
    }
    Ok(views)
}

/// The canonical key of requirement `id` in the reach, else `slug:KEY`; `None` once it is gone.
async fn requirement_key<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    slugs: &mut HashMap<ProjectId, String>,
    id: RequirementId,
) -> Result<Option<String>, ReadRefusal> {
    let Some(row) = store.requirement(id).await? else {
        return Ok(None);
    };
    let slug = slug_of(store, reach, slugs, row.project_id).await?;
    Ok(Some(reach.canonical_key(row.project_id, &slug, &row.key)))
}

/// The slug of `project`: the reach's (a scope row's is `@ws`), else the store's, else its id;
/// remembered in `slugs`.
async fn slug_of<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    slugs: &mut HashMap<ProjectId, String>,
    project: ProjectId,
) -> Result<String, ReadRefusal> {
    if let Some(slug) = reach.slug(project) {
        return Ok(slug.to_owned());
    }
    if let Some(slug) = slugs.get(&project) {
        return Ok(slug.clone());
    }
    let slug = WorkerStore::project(store, project)
        .await?
        .map_or_else(|| project.to_string(), |known| known.slug);
    slugs.insert(project, slug.clone());
    Ok(slug)
}

/// Every step of `runs`, by id: what an author is looked up in.
fn steps_of(runs: &[RunSummary]) -> HashMap<StepId, &RunStepSummary> {
    runs.iter()
        .flat_map(|run| &run.steps)
        .map(|step| (step.id, step))
        .collect()
}

/// The author of a row written by `step`, or by hand when `None` (`R-ID-6`).
fn author(step: Option<StepId>, steps: &HashMap<StepId, &RunStepSummary>) -> Author {
    match step {
        None => Author::Person,
        Some(step) => match steps.get(&step) {
            Some(summary) => Author::Agent {
                phase: Some(summary.phase_name.clone()),
                attempt: Some(summary.attempt),
                agent: summary.agent_name.clone(),
            },
            None => Author::Agent {
                phase: None,
                attempt: None,
                agent: None,
            },
        },
    }
}

/// `notes` newest first, by `(created_at, id)`.
fn newest_notes(mut notes: Vec<Note>) -> Vec<Note> {
    notes.sort_by_key(|note| core::cmp::Reverse((note.created_at, note.id)));
    notes
}

/// The page of `notes` (newest first) from `start`: at most [`NOTES_PAGE`] notes and
/// [`NOTES_BYTES`] of bodies as JSON writes them, the first note cut to the budget; and the next
/// page's cursor.
fn notes_page(
    notes: &[Note],
    start: usize,
    steps: &HashMap<StepId, &RunStepSummary>,
) -> (Vec<NoteView>, Option<String>) {
    let mut page = Vec::new();
    let mut bytes = 0;
    let mut next = start;
    while let Some(note) = notes.get(next) {
        if page.len() == NOTES_PAGE
            || (!page.is_empty() && bytes + json_text_len(&note.body) > NOTES_BYTES)
        {
            break;
        }
        let (body, truncated) = cut(&note.body, NOTES_BYTES);
        bytes += json_text_len(&body);
        page.push(NoteView {
            at: note.created_at,
            author: author(note.via_step_id, steps),
            body,
            truncated,
        });
        next += 1;
    }
    let cursor =
        (next < notes.len() && next > start).then(|| format!("notes:{}", notes[next - 1].id));
    (page, cursor)
}

/// The page of `runs` (newest first) from `start`: at most [`RUNS_PAGE`] runs, each step with
/// its commits; and the next page's cursor. `repos` is the project's
/// [`repos_with_archived`](WorkerStore::repos_with_archived) (MOD-106 P4), so a commit in a repo
/// archived since still names it.
async fn runs_page<S: WorkerStore>(
    store: &S,
    runs: &[RunSummary],
    start: usize,
    repos: &[Repo],
) -> Result<(Vec<RunView>, Option<String>), ReadRefusal> {
    let end = runs.len().min(start.saturating_add(RUNS_PAGE));
    let mut page = Vec::new();
    for run in runs.get(start..end).unwrap_or_default() {
        let mut steps = Vec::with_capacity(run.steps.len());
        for step in &run.steps {
            let commits = store
                .step_commits(step.id)
                .await?
                .into_iter()
                .map(|commit| CommitView {
                    repo: repos
                        .iter()
                        .find(|repo| repo.id == commit.repo_id)
                        .map_or_else(|| commit.repo_id.to_string(), |repo| repo.name.clone()),
                    before: commit.before_hash,
                    after: commit.after_hash,
                })
                .collect();
            steps.push(StepView {
                id: step.id,
                phase: step.phase_name.clone(),
                attempt: step.attempt,
                fanout: step.fanout_index,
                status: step.status,
                gate_outcome: step.gate_outcome,
                gate_note: step
                    .gate_note
                    .as_deref()
                    .map(|note| cut(note, RUN_TEXT_BYTES).0),
                verify_outcome: step.verify_outcome,
                exit_code: step.exit_code,
                agent: step.agent_name.clone(),
                commits,
            });
        }
        page.push(RunView {
            status: run.status,
            kind: run.kind,
            mode: run.mode,
            queued_at: run.queued_at,
            finished_at: run.finished_at,
            failure: run
                .failure
                .as_deref()
                .map(|failure| cut(failure, RUN_TEXT_BYTES).0),
            steps,
            steps_truncated: false,
        });
    }
    let cursor = (end < runs.len() && end > start).then(|| format!("runs:{}", runs[end - 1].id));
    Ok((page, cursor))
}

/// The root's live item links, out before in, then by kind and the other end's key bytes.
fn link_views(reach: &ReadReach, graph: &LinkGraph) -> Vec<LinkView> {
    let mut views: Vec<(Direction, LinkKind, String, LinkView)> = graph
        .edges
        .iter()
        .filter_map(|edge| {
            let (direction, other) = if edge.from_item_id == graph.root {
                (Direction::Out, edge.to_item_id)
            } else if edge.to_item_id == graph.root {
                (Direction::In, edge.from_item_id)
            } else {
                return None;
            };
            let node = graph.node(other)?;
            let qualified = format!("{}:{}", node.project_slug, node.key);
            let view = if reach.contains(node.project_id) {
                LinkView::InReach {
                    direction,
                    kind: edge.kind,
                    key: reach.canonical_key(node.project_id, &node.project_slug, &node.key),
                    title: one_line_title(&node.title),
                    state: node.state(),
                }
            } else {
                LinkView::Stub {
                    direction,
                    kind: edge.kind,
                    stub: stub_line(&qualified, &node.title, node.state()),
                }
            };
            Some((direction, edge.kind, qualified, view))
        })
        .collect();
    views.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then_with(|| left.1.as_str().cmp(right.1.as_str()))
            .then_with(|| left.2.as_bytes().cmp(right.2.as_bytes()))
    });
    views.into_iter().map(|(_, _, _, view)| view).collect()
}

/// The root's live document links, in [`LinkGraph::sort_documents`]' order.
fn document_link_views(reach: &ReadReach, graph: &LinkGraph) -> Vec<DocumentLinkView> {
    graph
        .documents
        .iter()
        .filter(|document| document.from_item_id == graph.root)
        .map(|document| {
            let in_reach = reach.contains(document.project_id);
            let owner = match &document.owner_key {
                Some(key) if in_reach => {
                    reach.canonical_key(document.project_id, &document.project_slug, key)
                }
                Some(key) => format!("{}:{key}", document.project_slug),
                None => document.project_slug.clone(),
            };
            DocumentLinkView {
                kind: document.kind,
                owner,
                doc_kind: document.doc_kind.clone(),
                version: document.version,
                latest: document.latest_version,
                title: in_reach.then(|| document.title.clone()),
            }
        })
        .collect()
}

/// The item's documents, one entry per kind (kinds by bytes) for its latest version.
fn document_kinds(
    documents: &[DocumentHead],
    steps: &HashMap<StepId, &RunStepSummary>,
) -> Vec<DocumentKindView> {
    let mut kinds: BTreeMap<&str, Vec<&DocumentHead>> = BTreeMap::new();
    for document in documents {
        kinds.entry(&document.kind).or_default().push(document);
    }
    kinds
        .into_iter()
        .filter_map(|(kind, versions)| {
            let latest = versions.iter().max_by_key(|document| document.version)?;
            Some(DocumentKindView {
                kind: kind.to_owned(),
                latest_version: latest.version,
                title: latest.title.clone(),
                versions: versions.len(),
                author: author(latest.produced_by_step_id, steps),
            })
        })
        .collect()
}

/// Scrubs a read's whole answer (plan D10): masks known secrets, and replaces each leaf the
/// scrubber cannot mask (for a credential-shaped key, the object holding it) with
/// `[withheld: it matched credential rule <rule>]`, until the answer is clean.
///
/// # Errors
/// [`Unmasked`] with the path `""` when the whole document matched a rule: the tool refuses the
/// read.
pub fn scrub_read(scrubber: &dyn Scrubber, value: &mut Value) -> Result<(), Unmasked> {
    // Each pass replaces a leaf or an object with a clean string, so the passes are bounded by
    // the nodes the answer holds.
    let mut passes = nodes(value) + 1;
    loop {
        let unmasked = match scrubber.scrub(value) {
            Ok(()) => return Ok(()),
            Err(unmasked) => unmasked,
        };
        if unmasked.path.is_empty() || passes == 0 {
            return Err(Unmasked {
                path: String::new(),
                rule: unmasked.rule,
            });
        }
        passes -= 1;
        match value.pointer_mut(&unmasked.path) {
            Some(slot) => *slot = Value::String(withheld(unmasked.rule)),
            // A pointer that names no node: fail closed.
            None => {
                return Err(Unmasked {
                    path: String::new(),
                    rule: unmasked.rule,
                });
            }
        }
    }
}

/// What a read returns in place of a leaf the scrubber could not mask.
fn withheld(rule: &str) -> String {
    format!("[withheld: it matched credential rule {rule}]")
}

/// How many nodes `value` holds, itself included.
fn nodes(value: &Value) -> usize {
    1 + match value {
        Value::Array(items) => items.iter().map(nodes).sum(),
        Value::Object(fields) => fields.values().map(nodes).sum(),
        _ => 0,
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use chrono::TimeDelta;
    use serde_json::json;
    use uuid::Uuid;

    use super::*;
    use crate::fixtures::{demo_at, demo_data, ids};
    use crate::model::link::{DocumentRef, ProposeDocumentLink, ProposeLink};
    use crate::model::{
        AcceptDraft, Claim, DocumentId, Draft, DraftId, GraphSnapshot, NewDocument, NewDraft,
        NewItem, NewNote, NewRun, NewRunStep, NewStatusRequest, NoteId, ProjectId, RunId,
        StatusRequestId, StepRole, WorkspaceId, WorkspaceProject,
    };
    use crate::scrub::{MinimalScrubber, REDACTED};
    use crate::store::{MemStore, StepFence, WriteStore};

    async fn reach(store: &MemStore, home: ProjectId, ws: Option<WorkspaceId>) -> ReadReach {
        WorkerStore::read_reach(store, home, ws)
            .await
            .expect("a fixture project")
    }

    fn query(limit: u8) -> ItemQuery {
        ItemQuery {
            text: None,
            statuses: None,
            project: None,
            limit,
            cursor: None,
        }
    }

    fn new_item(project_id: ProjectId, kind_id: crate::model::ItemKindId, body: &str) -> NewItem {
        NewItem {
            id: ItemId::new(),
            project_id,
            kind_id,
            title: "a read fixture".to_owned(),
            body: body.to_owned(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        }
    }

    fn new_note(item: ItemId, body: String, minute: i64) -> NewNote {
        NewNote {
            id: NoteId::new(),
            item_id: item,
            body,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
            via_step_id: None,
            created_at: demo_at(5, 0) + TimeDelta::minutes(minute),
        }
    }

    /// A hand-written document of `kind` on `item`, titled `title`.
    fn new_document(item: ItemId, kind: &str, title: &str) -> NewDocument {
        NewDocument {
            id: DocumentId::new(),
            item_id: item,
            kind: kind.to_owned(),
            title: title.to_owned(),
            body: format!("# {kind}\n"),
            produced_by_step_id: None,
            created_by: ids::USER,
            created_at: demo_at(5, 0),
        }
    }

    /// A run of `item` (an `htui` item with no live run) claimed by a fresh owner, with `steps`
    /// `implement` steps by `claude`: the steps and the fence that writes them.
    pub(super) async fn leased_steps(
        store: &MemStore,
        item: ItemId,
        steps: i32,
    ) -> (Vec<StepId>, StepFence) {
        let owner = Uuid::now_v7();
        let snapshot: GraphSnapshot = serde_json::from_value(
            demo_data().runs[0]
                .graph_snapshot
                .clone()
                .expect("the fixture run carries a snapshot"),
        )
        .expect("the fixture snapshot decodes");
        let run = RunId::new();
        WriteStore::create_run(
            store,
            NewRun {
                workspace_id: None,
                id: run,
                project_id: ids::PROJECT_HTUI,
                item_id: item,
                mode: RunMode::Manual,
                target_box_id: ids::BOX,
                executing_box_id: None,
                started_by: ids::USER,
                graph_snapshot: snapshot,
                repo_scope: Vec::new(),
                queued_at: Utc::now(),
                batch_id: None,
                target: None,
                parent_run_id: None,
                parent_step_id: None,
            },
        )
        .await
        .expect("the run is created");
        assert_eq!(
            WriteStore::claim_run(
                store,
                run,
                ids::BOX,
                owner,
                Utc::now(),
                TimeDelta::minutes(5)
            )
            .await
            .expect("the claim is answered"),
            Claim::Admitted
        );
        let mut ids = Vec::new();
        for position in 0..steps {
            let step = WriteStore::create_step(
                store,
                NewRunStep {
                    id: StepId::new(),
                    run_id: run,
                    position,
                    attempt: 1,
                    fanout_index: 0,
                    phase_name: "implement".to_owned(),
                    agent_id: Some(ids::AGENT_CLAUDE),
                    model: Some("opus".to_owned()),
                    role: StepRole::Step,
                    parent_step_id: None,
                    node_key: None,
                },
            )
            .await
            .expect("the step is created");
            ids.push(step.id);
        }
        (ids, StepFence::Lease(owner))
    }

    fn whole(read: ItemRead) -> ItemView {
        match read {
            ItemRead::Whole(view) => *view,
            other => panic!("expected the whole item, got {other:?}"),
        }
    }

    fn refused_text(result: Result<impl core::fmt::Debug, ReadRefusal>) -> String {
        match result {
            Err(refusal) => refusal.to_string(),
            Ok(answer) => panic!("expected a refusal, got {answer:?}"),
        }
    }

    #[tokio::test]
    async fn resolve_key_reads_bare_qualified_and_scope_row_keys_in_reach() {
        let store = MemStore::demo();
        let ws = WriteStore::mint_item(
            &store,
            new_item(ids::PROJECT_SCOPE_PLATFORM, ids::KIND_SCOPE_PLATFORM_WS, ""),
        )
        .await
        .expect("a WS item");
        let reach = reach(&store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await;
        for (key, expected) in [
            ("FEAT-1", ids::HTUI_FEAT_1),
            ("htui:FEAT-1", ids::HTUI_FEAT_1),
            ("agy:FEAT-1", ids::AGY_FEAT_1),
            ("@platform:WS-1", ws.id),
        ] {
            let item = resolve_key(&store, &reach, key)
                .await
                .unwrap_or_else(|refusal| panic!("`{key}`: {refusal}"));
            assert_eq!(item.id, expected, "`{key}`");
        }
    }

    #[tokio::test]
    async fn resolve_key_refuses_missing_and_out_of_reach_alike() {
        let store = MemStore::demo();
        let reach = reach(&store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await;
        for key in ["vulkan-tutorials:FEAT-1", "NOPE-9"] {
            let refusal = resolve_key(&store, &reach, key).await.expect_err(key);
            assert!(
                matches!(&refusal, ReadRefusal::OutOfScope(text)
                    if *text == format!("{key} is not an item of this workspace")),
                "`{key}`: {refusal:?}"
            );
            assert_eq!(
                refusal.to_string(),
                format!("out of scope: {key} is not an item of this workspace")
            );
        }
    }

    #[tokio::test]
    async fn item_query_lists_the_reach_in_store_order_and_pages() {
        let store = MemStore::demo();
        let reach = reach(&store, ids::PROJECT_AGY, None).await;
        let all = item_query(&store, &reach, &query(ITEM_QUERY_LIMIT_MAX))
            .await
            .expect("every item");
        let keys: Vec<&str> = all.items.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "ANA-1",
                "FEAT-1",
                "FIX-1",
                "htui:ANA-1",
                "htui:ANA-2",
                "htui:CLEAN-1",
                "htui:FEAT-1",
                "htui:FEAT-2",
                "htui:FEAT-3",
                "htui:FIX-1",
                "htui:TOOL-1",
            ],
            "agy first, then the platform scope row (no items), then htui; no vulkan"
        );
        assert_eq!(all.total, keys.len());
        assert_eq!(all.next_cursor, None);
        assert!(
            all.items
                .iter()
                .all(|row| row.project == "agy" || row.project == "htui")
        );

        let first = item_query(&store, &reach, &query(2)).await.expect("page 1");
        assert_eq!(first.items, all.items[..2]);
        assert_eq!(first.total, all.total);
        assert_eq!(first.next_cursor.as_deref(), Some("q:2"));
        let mut rest = Vec::new();
        let mut cursor = first.next_cursor;
        while let Some(at) = cursor {
            let page = item_query(
                &store,
                &reach,
                &ItemQuery {
                    cursor: Some(at),
                    ..query(4)
                },
            )
            .await
            .expect("a later page");
            assert_eq!(page.total, all.total);
            rest.extend(page.items);
            cursor = page.next_cursor;
        }
        assert_eq!(rest, all.items[2..]);
    }

    #[tokio::test]
    async fn item_query_text_matches_body_only_words() {
        let store = MemStore::demo();
        let minted = WriteStore::mint_item(
            &store,
            new_item(
                ids::PROJECT_HTUI,
                ids::KIND_HTUI_FEAT,
                "the body says Quixotic_50% once",
            ),
        )
        .await
        .expect("an item");
        let reach = reach(&store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await;
        for text in ["quixotic_50%", "  QUIXOTIC  "] {
            let page = item_query(
                &store,
                &reach,
                &ItemQuery {
                    text: Some(text.to_owned()),
                    ..query(ITEM_QUERY_LIMIT_DEFAULT)
                },
            )
            .await
            .expect(text);
            let keys: Vec<&str> = page.items.iter().map(|row| row.key.as_str()).collect();
            assert_eq!(keys, [minted.key.as_str()], "`{text}`");
            assert_eq!(page.total, 1);
        }
    }

    #[tokio::test]
    async fn item_query_narrows_to_a_project_slug_and_refuses_one_out_of_reach() {
        let store = MemStore::demo();
        let reach = reach(&store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await;
        let page = item_query(
            &store,
            &reach,
            &ItemQuery {
                project: Some("agy".to_owned()),
                statuses: Some(vec![Status::Open, Status::Blocked]),
                ..query(ITEM_QUERY_LIMIT_DEFAULT)
            },
        )
        .await
        .expect("agy is in reach");
        assert!(!page.items.is_empty());
        assert!(page.items.iter().all(|row| row.project == "agy"
            && row.key.starts_with("agy:")
            && row.state != ItemState::Closed));

        let refusal = item_query(
            &store,
            &reach,
            &ItemQuery {
                project: Some("vulkan-tutorials".to_owned()),
                ..query(ITEM_QUERY_LIMIT_DEFAULT)
            },
        )
        .await;
        assert_eq!(
            refused_text(refusal),
            "out of scope: project vulkan-tutorials is not in this workspace"
        );
    }

    #[tokio::test]
    async fn item_query_refuses_blank_text_bad_limit_and_a_foreign_cursor() {
        let store = MemStore::demo();
        let reach = reach(&store, ids::PROJECT_HTUI, None).await;
        let blank = ItemQuery {
            text: Some("  ".to_owned()),
            ..query(ITEM_QUERY_LIMIT_DEFAULT)
        };
        assert_eq!(
            refused_text(item_query(&store, &reach, &blank).await),
            "invalid arguments: text is empty"
        );
        for text in ["a\0b", "\0"] {
            let nul = ItemQuery {
                text: Some(text.to_owned()),
                ..query(ITEM_QUERY_LIMIT_DEFAULT)
            };
            assert_eq!(
                refused_text(item_query(&store, &reach, &nul).await),
                "invalid arguments: text may not contain NUL",
                "{text:?}: refused before either store is asked (Postgres fails it, `22021`)"
            );
        }
        for limit in [0, ITEM_QUERY_LIMIT_MAX + 1] {
            assert_eq!(
                refused_text(item_query(&store, &reach, &query(limit)).await),
                "invalid arguments: limit is 1 to 50"
            );
        }
        for cursor in ["notes:1", "q:", "q:x", "q:-1", "2"] {
            let foreign = ItemQuery {
                cursor: Some(cursor.to_owned()),
                ..query(ITEM_QUERY_LIMIT_DEFAULT)
            };
            assert_eq!(
                refused_text(item_query(&store, &reach, &foreign).await),
                "invalid arguments: unknown cursor",
                "`{cursor}`"
            );
        }
    }

    #[tokio::test]
    async fn item_read_marks_links_both_ways_and_stubs_the_out_of_reach_end() {
        let store = MemStore::demo();
        let reach = reach(&store, ids::PROJECT_AGY, None).await;
        let fix = whole(
            item_read(&store, &reach, ids::AGY_FIX_1, None)
                .await
                .expect("agy FIX-1"),
        );
        assert_eq!((fix.key.as_str(), fix.project.as_str()), ("FIX-1", "agy"));
        let vulkan = WorkerStore::item(&store, ids::VULKAN_FEAT_1)
            .await
            .expect("a read")
            .expect("vulkan FEAT-1");
        let graph = WorkerStore::links(&store, ids::AGY_FIX_1, 1)
            .await
            .expect("links");
        let vulkan_state = graph.node(ids::VULKAN_FEAT_1).expect("a node").state();
        let stub = stub_line("vulkan-tutorials:FEAT-1", &vulkan.title, vulkan_state);
        let ana = graph.node(ids::AGY_ANA_1).expect("a node");
        assert!(fix.links.contains(&LinkView::InReach {
            direction: Direction::Out,
            kind: LinkKind::BlockedBy,
            key: "ANA-1".to_owned(),
            title: one_line_title(&ana.title),
            state: ana.state(),
        }));
        assert!(fix.links.contains(&LinkView::Stub {
            direction: Direction::Out,
            kind: LinkKind::Origin,
            stub,
        }));
        assert!(fix.links.iter().any(|link| matches!(link,
            LinkView::InReach { direction: Direction::Out, kind: LinkKind::Origin, key, .. }
                if key == "htui:TOOL-1")));
        assert_eq!(fix.links.len(), 3, "{:?}", fix.links);
        let json = serde_json::to_value(&fix.links).expect("json");
        assert!(json.as_array().expect("an array").iter().any(|link| link
            == &json!({"direction": "out", "kind": "origin", "stub": stub_line(
                "vulkan-tutorials:FEAT-1", &vulkan.title, vulkan_state)})));

        let reach = self::reach(&store, ids::PROJECT_HTUI, None).await;
        let feat = whole(
            item_read(&store, &reach, ids::HTUI_FEAT_1, None)
                .await
                .expect("htui FEAT-1"),
        );
        let ins: Vec<(LinkKind, &str)> = feat
            .links
            .iter()
            .filter_map(|link| match link {
                LinkView::InReach {
                    direction: Direction::In,
                    kind,
                    key,
                    ..
                } => Some((*kind, key.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            ins,
            [
                (LinkKind::BlockedBy, "FEAT-2"),
                (LinkKind::Relates, "FEAT-3")
            ],
            "live in-edges only: TOOL-1's is a tombstone"
        );
        let feat_graph = WorkerStore::links(&store, ids::HTUI_FEAT_1, 1)
            .await
            .expect("links");
        let ana = feat_graph.node(ids::HTUI_ANA_1).expect("a node");
        assert!(feat.links.contains(&LinkView::InReach {
            direction: Direction::Out,
            kind: LinkKind::Origin,
            key: "ANA-1".to_owned(),
            title: one_line_title(&ana.title),
            state: ana.state(),
        }));
        assert_eq!(feat.links.len(), 3, "{:?}", feat.links);
        assert!(
            feat.links.iter().all(|link| !matches!(link,
                LinkView::InReach { key, .. } if key == "FEAT-1")),
            "no edge between two other nodes"
        );
    }

    #[tokio::test]
    async fn item_read_marks_note_and_document_authors() {
        let store = MemStore::demo();
        let mut by_step = new_note(ids::HTUI_FEAT_1, "the plan step's note".to_owned(), 0);
        by_step.via_step_id = Some(ids::STEP_PLAN);
        WriteStore::add_step_note(&store, StepFence::Unleased, by_step)
            .await
            .expect("a step note");
        let reach = reach(&store, ids::PROJECT_HTUI, None).await;
        let feat = whole(
            item_read(&store, &reach, ids::HTUI_FEAT_1, None)
                .await
                .expect("htui FEAT-1"),
        );
        let json = serde_json::to_value(&feat).expect("json");
        let notes = json["notes"].as_array().expect("notes");
        assert_eq!(notes.len(), 3);
        assert_eq!(notes[0]["body"], "the plan step's note", "newest first");
        assert_eq!(
            notes[0]["author"],
            json!({"by": "agent", "phase": "plan", "attempt": 1, "agent": "claude"})
        );
        assert_eq!(notes[1]["author"], json!({"by": "person"}));
        assert_eq!(notes[2]["author"], json!({"by": "person"}));

        let documents = json["documents"].as_array().expect("documents");
        let kinds: Vec<&str> = documents
            .iter()
            .map(|doc| doc["kind"].as_str().expect("a kind"))
            .collect();
        assert_eq!(kinds, ["plan", "prd"], "kinds by bytes");
        assert_eq!(
            documents[0],
            json!({
                "kind": "plan",
                "latest_version": 2,
                "title": "Plan: TUI scaffold (revised)",
                "versions": 2,
                "author": {"by": "agent", "phase": "plan", "attempt": 1, "agent": "claude"},
            })
        );
        assert_eq!(documents[1]["author"], json!({"by": "person"}));
    }

    #[tokio::test]
    async fn item_read_names_each_step_by_id() {
        let store = MemStore::demo();
        let reach = reach(&store, ids::PROJECT_HTUI, None).await;
        let feat = whole(
            item_read(&store, &reach, ids::HTUI_FEAT_1, None)
                .await
                .expect("htui FEAT-1"),
        );
        let json = serde_json::to_value(&feat).expect("json");
        let plan_steps: Vec<&Value> = json["runs"]
            .as_array()
            .expect("runs")
            .iter()
            .flat_map(|run| run["steps"].as_array().expect("steps"))
            .filter(|step| step["phase"] == "plan")
            .collect();
        assert_eq!(
            plan_steps.len(),
            1,
            "FEAT-1's one plan step: {plan_steps:?}"
        );
        assert_eq!(
            plan_steps[0]["id"],
            serde_json::to_value(ids::STEP_PLAN).expect("a step id"),
            "the step's id is what transcript_read names it by"
        );
    }

    #[tokio::test]
    async fn item_read_pages_notes_and_runs_by_cursor() {
        let store = MemStore::demo();
        let item =
            WriteStore::mint_item(&store, new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, ""))
                .await
                .expect("an item");
        for n in 0..25 {
            WriteStore::add_note(&store, new_note(item.id, format!("note {n}"), n))
                .await
                .expect("a note");
        }
        let reach = reach(&store, ids::PROJECT_HTUI, None).await;
        let first = whole(
            item_read(&store, &reach, item.id, None)
                .await
                .expect("whole"),
        );
        let bodies = |notes: &[NoteView]| -> Vec<String> {
            notes.iter().map(|note| note.body.clone()).collect()
        };
        assert_eq!(
            bodies(&first.notes),
            (15..25)
                .rev()
                .map(|n| format!("note {n}"))
                .collect::<Vec<_>>()
        );
        let mut seen = first.notes.len();
        let mut cursor = first.notes_next.clone();
        let mut sizes = vec![first.notes.len()];
        while let Some(at) = cursor {
            let ItemRead::Notes(page) = item_read(&store, &reach, item.id, Some(&at))
                .await
                .expect("a notes page")
            else {
                panic!("a notes cursor answers notes");
            };
            assert_eq!(page.key, item.key);
            assert_eq!(
                bodies(&page.notes),
                (0..25 - seen)
                    .rev()
                    .take(10)
                    .map(|n| format!("note {n}"))
                    .collect::<Vec<_>>()
            );
            seen += page.notes.len();
            sizes.push(page.notes.len());
            cursor = page.notes_next;
        }
        assert_eq!(sizes, [10, 10, 5]);

        let foreign = format!("notes:{}", ids::NOTE_1);
        assert_eq!(
            refused_text(item_read(&store, &reach, item.id, Some(&foreign)).await),
            "invalid arguments: unknown cursor"
        );
        for bad in ["q:2", "notes:", "runs:nope"] {
            assert_eq!(
                refused_text(item_read(&store, &reach, item.id, Some(bad)).await),
                "invalid arguments: unknown cursor",
                "`{bad}`"
            );
        }

        let feat = whole(
            item_read(&store, &reach, ids::HTUI_FEAT_1, None)
                .await
                .expect("FEAT-1"),
        );
        assert!(!feat.runs.is_empty() && feat.runs.len() <= RUNS_PAGE);
        assert_eq!(feat.runs_next, None);
        let runs = WorkerStore::runs(&store, ids::HTUI_FEAT_1)
            .await
            .expect("runs");
        let last = format!("runs:{}", runs.last().expect("a run").id);
        let ItemRead::Runs(after) = item_read(&store, &reach, ids::HTUI_FEAT_1, Some(&last))
            .await
            .expect("a runs page")
        else {
            panic!("a runs cursor answers runs");
        };
        assert!(after.runs.is_empty() && after.runs_next.is_none());
        let foreign = format!("runs:{}", ids::RUN_3);
        assert_eq!(
            refused_text(item_read(&store, &reach, ids::HTUI_FEAT_1, Some(&foreign)).await),
            "invalid arguments: unknown cursor"
        );
    }

    /// MOD-106 P4 (MOD-145 F1 S-M2): the run history names a repo by name after it is
    /// archived, on the whole item and on a runs page, never by its id.
    #[tokio::test]
    async fn item_read_names_an_archived_repos_commits_by_name() {
        let store = MemStore::demo();
        let repo = WriteStore::create_repo(
            &store,
            crate::model::NewRepo {
                id: crate::model::RepoId::new(),
                project_id: ids::PROJECT_HTUI,
                name: "gone-repo".to_owned(),
                vcs: crate::model::Vcs::Git,
                remote_url: None,
                default_branch: Some("main".to_owned()),
                is_primary: true,
            },
        )
        .await
        .expect("a repo");
        let item =
            WriteStore::mint_item(&store, new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, ""))
                .await
                .expect("an item");
        let (steps, fence) = leased_steps(&store, item.id, 1).await;
        WriteStore::record_commits(
            &store,
            fence,
            steps[0],
            &[crate::model::RunStepCommit {
                run_step_id: steps[0],
                repo_id: repo.id,
                before_hash: "aaaa".to_owned(),
                after_hash: Some("bbbb".to_owned()),
            }],
        )
        .await
        .expect("the commits are recorded");
        let older = WorkerStore::runs(&store, item.id).await.expect("runs")[0].id;
        WriteStore::fail_run(&store, older, "ended", Utc::now())
            .await
            .expect("the run ends");
        leased_steps(&store, item.id, 1).await;
        let archived = WriteStore::archive_repo(&store, repo.id, repo.updated_at, None)
            .await
            .expect("the archive is answered");
        assert!(
            matches!(archived, crate::store::CasOutcome::Applied(_)),
            "the repo is archived: {archived:?}"
        );

        let reach = reach(&store, ids::PROJECT_HTUI, None).await;
        let commit_repos = |runs: &[RunView]| -> Vec<String> {
            runs.iter()
                .flat_map(|run| &run.steps)
                .flat_map(|step| &step.commits)
                .map(|commit| commit.repo.clone())
                .collect()
        };
        let view = whole(
            item_read(&store, &reach, item.id, None)
                .await
                .expect("the item"),
        );
        assert_eq!(commit_repos(&view.runs), ["gone-repo"], "the whole item");
        let runs = WorkerStore::runs(&store, item.id).await.expect("runs");
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[1].id, older, "the runs are newest first");
        let ItemRead::Runs(page) = item_read(
            &store,
            &reach,
            item.id,
            Some(&format!("runs:{}", runs[0].id)),
        )
        .await
        .expect("a runs page") else {
            panic!("a runs cursor answers runs");
        };
        assert_eq!(commit_repos(&page.runs), ["gone-repo"], "a runs page");
    }

    #[tokio::test]
    async fn item_read_caps_body_and_stays_within_the_read_budget() {
        let store = MemStore::demo();
        let body = "é".repeat(10 * 1024) + "tail";
        let item = WriteStore::mint_item(
            &store,
            new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, &body),
        )
        .await
        .expect("an item");
        for n in 0..30 {
            WriteStore::add_note(&store, new_note(item.id, "n".repeat(4 * 1024), n))
                .await
                .expect("a note");
        }
        let reach = reach(&store, ids::PROJECT_HTUI, None).await;
        let view = whole(
            item_read(&store, &reach, item.id, None)
                .await
                .expect("whole"),
        );
        assert!(view.body_truncated);
        assert_eq!(
            view.body.len(),
            ITEM_BODY_BYTES,
            "é is two bytes: the cut lands on one"
        );
        assert!(body.starts_with(&view.body));
        assert_eq!(view.notes.len(), NOTES_BYTES / (4 * 1024));
        assert!(view.notes_next.is_some());
        let bytes = serde_json::to_vec(&view).expect("json").len();
        assert!(bytes <= READ_BUDGET, "{bytes} bytes");

        let long =
            WriteStore::mint_item(&store, new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, ""))
                .await
                .expect("an item");
        WriteStore::add_note(&store, new_note(long.id, "x".repeat(NOTES_BYTES + 7), 0))
            .await
            .expect("a long note");
        let view = whole(
            item_read(&store, &reach, long.id, None)
                .await
                .expect("whole"),
        );
        assert_eq!(view.notes.len(), 1);
        assert!(view.notes[0].truncated);
        assert_eq!(
            view.notes[0].body.len(),
            NOTES_BYTES - TOKEN_BACK_OFF,
            "one token run: the cut backs off"
        );
        assert!(!view.body_truncated);
        let json = serde_json::to_value(&view).expect("json");
        assert!(json.get("body_truncated").is_none(), "absent when not cut");
    }

    #[test]
    fn json_text_len_counts_what_serde_json_writes() {
        let chars = (0..0x80)
            .filter_map(char::from_u32)
            .chain(['é', '€', '\u{2028}', '\u{1f600}']);
        for c in chars {
            let text = c.to_string();
            let written = serde_json::to_string(&text).expect("json").len();
            assert_eq!(json_text_len(&text) + 2, written, "{c:?}");
        }
        assert_eq!(
            cut("\n\n\n", 5),
            ("\n\n".to_owned(), true),
            "4 bytes as JSON"
        );
        assert_eq!(
            cut("a\u{1}", 6),
            ("a".to_owned(), true),
            "a control char is 6"
        );
        assert_eq!(cut("é\"", 4), ("é\"".to_owned(), false));
    }

    /// MOD-112 M2 R1 M-1: a cut inside a token run drops the run's head too, so no credential's
    /// first characters stay behind; a run longer than the back-off loses only the back-off.
    #[test]
    fn cut_backs_out_of_a_token_run() {
        let key = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789";
        let text = format!("the key is {key} and more");
        for max in 12..text.find(" and").expect("and") {
            let (kept, was_cut) = cut(&text, max);
            assert!(was_cut);
            assert_eq!(kept, "the key is ", "cut at {max}");
        }
        assert_eq!(cut(&text, 10), ("the key is".to_owned(), true));
        assert_eq!(cut("é-abc", 4), ("é".to_owned(), true), "a multibyte stop");
        assert_eq!(cut("abcdef", 3), (String::new(), true), "one run: nothing");

        let run = "x".repeat(2 * TOKEN_BACK_OFF);
        let (kept, was_cut) = cut(&run, TOKEN_BACK_OFF + 10);
        assert!(was_cut);
        assert_eq!(kept.len(), 10, "at most TOKEN_BACK_OFF bytes back");
        assert_eq!(
            token_safe_end(&run, run.len()),
            run.len(),
            "the end is no cut"
        );
        assert_eq!(token_safe_end("ab cd", 2), 2, "a space after: not in a run");
    }

    /// M3 R1 L2: a cut inside a run that holds a credential longer than the back-off (a JWT's
    /// first two segments are unbounded) drops the whole run, so no part of it stays behind; the
    /// run's end is where the whole token ends.
    #[test]
    fn a_cut_inside_a_long_jwt_drops_the_whole_run() {
        let jwt = format!(
            "eyJ{}.eyJ{}.{}",
            "Q7".repeat(165),
            "Q7".repeat(165),
            "Q7".repeat(15)
        );
        assert!(jwt.len() > 2 * TOKEN_BACK_OFF);
        for lead in ["the token is ", "the token is aaaa.", "the token is x-"] {
            let text = format!("{lead}{jwt} and more");
            let run = "the token is ".len();
            let end = lead.len() + jwt.len();
            for max in (run + 1..end).step_by(11) {
                let (kept, was_cut) = cut(&text, max);
                assert!(was_cut);
                assert_eq!(kept, "the token is ", "{lead:?} cut at {max}");
                assert_eq!(token_run_end(&text, max), end, "{lead:?} at {max}");
            }
        }
        assert_eq!(token_run_end("ab cd", 2), 2, "not in a run: where it is");
        assert_eq!(token_run_end("abcd", 2), 4, "a run to the text's end");
    }

    #[tokio::test]
    async fn item_read_trims_its_lists_to_the_read_budget_however_the_text_escapes() {
        let store = MemStore::demo();
        // 10 JSON bytes for every 3 of text: a newline, a control char and a quote.
        let escaping = "\n\u{1}\"".repeat(8 * 1024);
        let item = WriteStore::mint_item(
            &store,
            new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, &escaping),
        )
        .await
        .expect("an item");
        for n in 0..12 {
            WriteStore::add_note(&store, new_note(item.id, escaping.clone(), n))
                .await
                .expect("a note");
        }
        let (steps, fence) = leased_steps(&store, item.id, 40).await;
        let title = "\u{1}".repeat(200);
        for _ in 0..120 {
            let target = WriteStore::mint_item(
                &store,
                NewItem {
                    title: title.clone(),
                    ..new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "")
                },
            )
            .await
            .expect("a linked item");
            WriteStore::write_document(&store, new_document(target.id, "spec", &title))
                .await
                .expect("a document");
            WriteStore::propose_link(
                &store,
                fence,
                ProposeLink {
                    from: item.id,
                    to: target.id,
                    kind: LinkKind::Relates,
                    step: steps[0],
                },
            )
            .await
            .expect("a link");
            WriteStore::propose_document_link(
                &store,
                fence,
                ProposeDocumentLink {
                    from: item.id,
                    kind: ArtifactLinkKind::Relates,
                    to: DocumentRef {
                        owner: target.key.clone(),
                        kind: "spec".to_owned(),
                        version: None,
                    },
                    step: steps[0],
                },
            )
            .await
            .expect("a document link");
        }
        for step in &steps {
            let at = demo_at(5, 0);
            WriteStore::transition_step(
                &store,
                *step,
                StepStatus::Pending,
                StepStatus::Running,
                at,
            )
            .await
            .expect("the step runs");
            assert!(
                WriteStore::interrupt_step(&store, *step, &escaping, at)
                    .await
                    .expect("the step fails")
            );
        }

        let reach = reach(&store, ids::PROJECT_HTUI, None).await;
        let view = whole(
            item_read(&store, &reach, item.id, None)
                .await
                .expect("whole"),
        );
        let bytes = serde_json::to_vec(&view).expect("json").len();
        assert!(bytes <= READ_BUDGET, "{bytes} bytes");
        assert!(view.body_truncated);
        assert!(json_text_len(&view.body) <= ITEM_BODY_BYTES);
        assert!(escaping.starts_with(&view.body));
        let note_bytes: usize = view
            .notes
            .iter()
            .map(|note| json_text_len(&note.body))
            .sum();
        assert!(note_bytes <= NOTES_BYTES, "{note_bytes} note bytes");
        assert!(view.notes_next.is_some());
        assert!(view.links_truncated && view.links.len() < 120);
        assert!(view.document_links_truncated && view.document_links.len() < 120);
        let run = view.runs.first().expect("the run");
        assert!(run.steps_truncated && run.steps.len() < steps.len());
        assert!(!run.steps.is_empty(), "the budget holds some steps");
        assert!(run.steps.iter().all(|step| {
            step.gate_note
                .as_deref()
                .is_some_and(|note| json_text_len(note) <= RUN_TEXT_BYTES)
        }));
        let json = serde_json::to_value(&view).expect("json");
        assert_eq!(json["links_truncated"], true);
        assert_eq!(json["document_links_truncated"], true);
        assert_eq!(json["runs"][0]["steps_truncated"], true);
        assert!(
            json.get("documents_truncated").is_none(),
            "absent when whole"
        );

        let ItemRead::Notes(more) = item_read(&store, &reach, item.id, view.notes_next.as_deref())
            .await
            .expect("the next notes page")
        else {
            panic!("a notes cursor answers notes");
        };
        assert!(
            !more.notes.is_empty(),
            "the cursor pages on past the page kept"
        );
    }

    #[test]
    fn a_runs_page_sheds_steps_of_its_last_run_to_the_read_budget() {
        let step = |n: i32| StepView {
            id: StepId::new(),
            phase: "implement".to_owned(),
            attempt: 1,
            fanout: n,
            status: StepStatus::Failed,
            gate_outcome: None,
            gate_note: Some(cut(&"\n".repeat(4 * 1024), RUN_TEXT_BYTES).0),
            verify_outcome: None,
            exit_code: None,
            agent: None,
            commits: Vec::new(),
        };
        let run = |steps: i32| RunView {
            status: RunStatus::Failed,
            kind: RunKind::Graph,
            mode: RunMode::Manual,
            queued_at: demo_at(5, 0),
            finished_at: None,
            failure: None,
            steps: (0..steps).map(step).collect(),
            steps_truncated: false,
        };
        let mut page = RunsPage {
            key: "FEAT-1".to_owned(),
            runs: vec![run(30), run(30)],
            runs_next: None,
        };
        fit_runs_page(&mut page);
        let bytes = json_len(&page);
        assert!(bytes <= READ_BUDGET, "{bytes} bytes");
        assert!(page.runs[1].steps_truncated && page.runs[1].steps.len() < 30);
        assert!(!page.runs[0].steps_truncated && page.runs[0].steps.len() == 30);
    }

    #[tokio::test]
    async fn item_read_titles_only_document_links_whose_owner_is_in_reach() {
        let store = MemStore::demo();
        for (item, title) in [
            (ids::VULKAN_FEAT_1, "the vulkan spec"),
            (ids::AGY_FEAT_1, "the agy spec"),
        ] {
            WriteStore::write_document(&store, new_document(item, "spec", title))
                .await
                .expect("a document");
        }
        // htui joins Graphics: its link reach (every workspace of the project) then holds
        // vulkan-tutorials, while a run that recorded Platform reads only Platform.
        store
            .upsert_workspace_project(&WorkspaceProject {
                workspace_id: ids::WORKSPACE_GRAPHICS,
                project_id: ids::PROJECT_HTUI,
                position: 5,
            })
            .await
            .expect("htui joins Graphics");
        for owner in ["vulkan-tutorials:FEAT-1", "agy:FEAT-1"] {
            WriteStore::propose_document_link(
                &store,
                StepFence::Unleased,
                ProposeDocumentLink {
                    from: ids::HTUI_FEAT_1,
                    kind: ArtifactLinkKind::Relates,
                    to: DocumentRef {
                        owner: owner.to_owned(),
                        kind: "spec".to_owned(),
                        version: None,
                    },
                    step: ids::STEP_PLAN,
                },
            )
            .await
            .expect(owner);
        }
        let reach = reach(&store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await;
        let feat = whole(
            item_read(&store, &reach, ids::HTUI_FEAT_1, None)
                .await
                .expect("htui FEAT-1"),
        );
        let spec = |owner: &str| {
            feat.document_links
                .iter()
                .find(|link| link.doc_kind == "spec" && link.owner == owner)
                .unwrap_or_else(|| panic!("{owner}: {:?}", feat.document_links))
                .clone()
        };
        let vulkan = spec("vulkan-tutorials:FEAT-1");
        assert_eq!(vulkan.title, None, "out of reach: no title");
        assert_eq!((vulkan.version, vulkan.latest), (1, 1));
        let agy = spec("agy:FEAT-1");
        assert_eq!(agy.title.as_deref(), Some("the agy spec"));
        let json = serde_json::to_value(&feat.document_links).expect("json");
        assert!(
            json.as_array()
                .expect("an array")
                .iter()
                .any(|link| link["owner"] == "vulkan-tutorials:FEAT-1"
                    && link.get("title").is_none())
        );
    }

    #[test]
    fn scrub_read_withholds_only_the_unmaskable_leaf() {
        let scrubber = MinimalScrubber::new(["hunter2-known-secret".to_owned()]);
        let credential = "sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaa";
        let mut value = json!({
            "key": "FEAT-1",
            "notes": [
                {"at": "2026-09-01T00:00:00Z", "author": {"by": "person"},
                 "body": format!("the key is {credential}")},
                {"at": "2026-09-01T00:00:00Z", "author": {"by": "person"},
                 "body": "uses hunter2-known-secret here"},
            ],
        });
        scrub_read(&scrubber, &mut value).expect("withheld, not refused");
        assert_eq!(
            value["notes"][0]["body"],
            "[withheld: it matched credential rule anthropic_api_key]"
        );
        assert_eq!(value["notes"][0]["author"], json!({"by": "person"}));
        assert_eq!(value["notes"][0]["at"], "2026-09-01T00:00:00Z");
        assert_eq!(value["notes"][1]["body"], format!("uses {REDACTED} here"));
        assert_eq!(value["key"], "FEAT-1");

        let mut keyed = json!({"notes": {credential: "a value"}, "key": "FEAT-1"});
        scrub_read(&scrubber, &mut keyed).expect("withheld, not refused");
        assert_eq!(
            keyed,
            json!({"notes": "[withheld: it matched credential rule anthropic_api_key]",
                   "key": "FEAT-1"})
        );

        let mut whole = json!(credential);
        let refusal = scrub_read(&scrubber, &mut whole).expect_err("the whole document");
        assert_eq!(refusal.path, "");
        assert_eq!(refusal.rule, "anthropic_api_key");
    }

    /// A draft titled `title` of `kind` in `project`, proposed by `step`.
    fn new_draft(
        project_id: ProjectId,
        kind_id: crate::model::ItemKindId,
        title: &str,
        step: StepId,
    ) -> NewDraft {
        NewDraft {
            id: DraftId::new(),
            project_id,
            kind_id,
            title: title.to_owned(),
            body: "why it is needed".to_owned(),
            step,
        }
    }

    /// Proposes `new` under `fence`.
    async fn propose(store: &MemStore, fence: StepFence, new: NewDraft) -> Draft {
        DraftStore::propose_draft(store, fence, new)
            .await
            .expect("a draft")
    }

    /// Accepts `draft` as an item of its own project and kind, by hand.
    async fn accept(store: &MemStore, draft: &Draft) -> Item {
        let kind = draft.kind_id.expect("the draft's kind");
        DraftStore::accept_draft(
            store,
            AcceptDraft {
                draft: draft.id,
                item: NewItem {
                    title: draft.title.clone(),
                    ..new_item(draft.project_id, kind, "")
                },
            },
        )
        .await
        .expect("accepted")
        .item
    }

    /// MOD-112 M5 D10: `item_read_for` with the session's run lists that run's drafts, by number,
    /// of every status; another run's are never listed, and without a run (`item_read`) none.
    /// Two runs of one item (the demo's `FEAT-1` holds a live run, so a fresh `FEAT`): run A
    /// proposes and fails, then run B proposes.
    #[tokio::test]
    async fn item_read_lists_the_own_runs_drafts_only() {
        let store = MemStore::demo();
        let feat =
            WriteStore::mint_item(&store, new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, ""))
                .await
                .expect("an item");
        let (a, fence_a) = leased_steps(&store, feat.id, 1).await;
        let accepted = propose(
            &store,
            fence_a,
            new_draft(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "accept me", a[0]),
        )
        .await;
        let rejected = propose(
            &store,
            fence_a,
            new_draft(ids::PROJECT_AGY, ids::KIND_AGY_FIX, "reject me", a[0]),
        )
        .await;
        let pending = propose(
            &store,
            fence_a,
            new_draft(ids::PROJECT_HTUI, ids::KIND_HTUI_FIX, "leave me", a[0]),
        )
        .await;
        let far = propose(
            &store,
            fence_a,
            new_draft(ids::PROJECT_VULKAN, ids::KIND_VULKAN_FEAT, "far away", a[0]),
        )
        .await;
        WriteStore::fail_run(&store, accepted.run_id, "ended", Utc::now())
            .await
            .expect("run A ends");
        let (b, fence_b) = leased_steps(&store, feat.id, 1).await;
        let other = propose(
            &store,
            fence_b,
            new_draft(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "run b's", b[0]),
        )
        .await;
        assert_eq!(accepted.run_id, far.run_id);
        assert_ne!(accepted.run_id, other.run_id);
        let minted = accept(&store, &accepted).await;
        let far_item = accept(&store, &far).await;
        DraftStore::reject_draft(&store, rejected.id, ids::USER, Some("not now".to_owned()))
            .await
            .expect("rejected");

        let reach = reach(&store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await;
        let own = whole(
            item_read_for(&store, &reach, feat.id, None, Some(accepted.run_id))
                .await
                .expect("the item"),
        );
        let author = json!({"by": "agent", "phase": "implement", "attempt": 1, "agent": "claude"});
        assert_eq!(
            serde_json::to_value(&own).expect("json")["drafts"],
            json!([
                {"draft": accepted.reference().to_string(), "project": "htui", "kind": "FEAT",
                 "title": "accept me", "status": "accepted", "item": minted.key,
                 "author": author},
                {"draft": rejected.reference().to_string(), "project": "agy", "kind": "FIX",
                 "title": "reject me", "status": "rejected", "reason": "not now",
                 "author": author},
                {"draft": pending.reference().to_string(), "project": "htui", "kind": "FIX",
                 "title": "leave me", "status": "pending", "author": author},
                {"draft": far.reference().to_string(), "project": "vulkan-tutorials",
                 "kind": "FEAT", "title": "far away", "status": "accepted",
                 "item": format!("vulkan-tutorials:{}", far_item.key), "author": author},
            ])
        );

        let theirs = whole(
            item_read_for(&store, &reach, feat.id, None, Some(other.run_id))
                .await
                .expect("the item"),
        );
        let titles: Vec<&str> = theirs.drafts.iter().map(|d| d.title.as_str()).collect();
        assert_eq!(titles, ["run b's"], "another run's drafts are not listed");

        let plain = whole(
            item_read(&store, &reach, feat.id, None)
                .await
                .expect("the item"),
        );
        assert!(plain.drafts.is_empty());
        let json = serde_json::to_value(&plain).expect("json");
        assert!(json.get("drafts").is_none(), "absent when empty: {json}");
        assert!(json.get("from_draft").is_none(), "minted by hand");
    }

    /// MOD-112 M5 D10 (ANA-36 §7.4 rule 3): an item an accepted draft minted carries
    /// `from_draft` for every reader, with no run of its own.
    #[tokio::test]
    async fn an_accepted_item_carries_from_draft() {
        let store = MemStore::demo();
        let (steps, fence) = leased_steps(&store, ids::HTUI_ANA_2, 1).await;
        let draft = propose(
            &store,
            fence,
            new_draft(
                ids::PROJECT_AGY,
                ids::KIND_AGY_FEAT,
                "from a draft",
                steps[0],
            ),
        )
        .await;
        let minted = accept(&store, &draft).await;
        let decided = DraftStore::draft(&store, draft.id)
            .await
            .expect("a read")
            .expect("the draft");

        let reach = reach(&store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await;
        let view = whole(
            item_read(&store, &reach, minted.id, None)
                .await
                .expect("the minted item"),
        );
        assert_eq!(
            view.from_draft,
            Some(FromDraftView {
                draft: draft.reference().to_string(),
                proposed_by_step: Some(steps[0]),
                accepted_at: decided.decided_at.expect("decided"),
            })
        );
        let json = serde_json::to_value(&view).expect("json");
        assert_eq!(
            json["from_draft"]["draft"],
            draft.reference().to_string(),
            "{json}"
        );
        assert_eq!(
            json["from_draft"]["proposed_by_step"],
            serde_json::to_value(steps[0]).expect("a step id")
        );
        assert!(json.get("drafts").is_none(), "{json}");
    }

    /// Review R1 L6: an item past the budget sheds its own run's drafts from the end, marked
    /// `drafts_truncated`, before any note goes.
    #[test]
    fn fit_item_sheds_drafts_before_notes() {
        let draft = |number: usize| DraftView {
            draft: format!("draft:{number}"),
            project: "htui".to_owned(),
            kind: Some("FEAT".to_owned()),
            title: "t".repeat(crate::model::DRAFT_TITLE_MAX),
            status: DraftStatus::Rejected,
            item: None,
            reason: Some("r".repeat(crate::model::draft::DRAFT_REASON_MAX)),
            author: Author::Agent {
                phase: Some("implement".to_owned()),
                attempt: Some(1),
                agent: None,
            },
        };
        let note = |body: String| NoteView {
            at: DateTime::UNIX_EPOCH,
            author: Author::Person,
            body,
            truncated: false,
        };
        let mut view = ItemView {
            key: "ANA-2".to_owned(),
            project: "htui".to_owned(),
            title: "a title".to_owned(),
            title_truncated: false,
            status: Status::Open,
            state: ItemState::of(Status::Open, None),
            resolution: None,
            body: "b".repeat(ITEM_BODY_BYTES),
            body_truncated: false,
            links: Vec::new(),
            links_truncated: false,
            document_links: Vec::new(),
            document_links_truncated: false,
            documents: Vec::new(),
            documents_truncated: false,
            notes: vec![note("n".repeat(6 * 1024)), note("o".repeat(6 * 1024))],
            notes_next: None,
            runs: Vec::new(),
            runs_next: None,
            drafts: (1..=crate::model::DRAFTS_PER_RUN).map(draft).collect(),
            drafts_truncated: false,
            from_draft: None,
            requirement_drafts: Vec::new(),
            requirement_drafts_truncated: false,
            status_requests: Vec::new(),
            status_requests_truncated: false,
        };
        assert!(
            json_len(&view) > READ_BUDGET,
            "the item starts past the budget"
        );
        fit_item(&mut view, &[]);
        assert!(json_len(&view) <= READ_BUDGET, "{} bytes", json_len(&view));
        assert!(view.drafts_truncated);
        assert!(
            !view.drafts.is_empty() && view.drafts.len() < crate::model::DRAFTS_PER_RUN,
            "{} drafts kept",
            view.drafts.len()
        );
        assert_eq!(
            view.drafts[0].draft, "draft:1",
            "the tail goes, the first stay"
        );
        assert_eq!(view.notes.len(), 2, "no note goes while a draft can");
        assert_eq!(view.notes_next, None);
        let json = serde_json::to_value(&view).expect("json");
        assert_eq!(json["drafts_truncated"], true);
    }

    /// MOD-118 M4 D10: an item past the budget sheds its own run's requirement drafts from the
    /// end, marked `requirement_drafts_truncated`, before an item draft or a note goes.
    #[test]
    fn fit_item_sheds_requirement_drafts_before_drafts_and_notes() {
        let requirement_draft = |number: usize| RequirementDraftView {
            draft: format!("draft:{number}"),
            kind: RequirementDraftOp::Split,
            scope: "@platform".to_owned(),
            key: Some("W-PLT-1".to_owned()),
            version: None,
            status: DraftStatus::Accepted,
            keys: (1..=8).map(|n| format!("agy:R-DRV-{n}")).collect(),
            version_written: None,
            reason: Some("r".repeat(crate::model::draft::DRAFT_REASON_MAX)),
            author: Author::Person,
        };
        let draft = DraftView {
            draft: "draft:99".to_owned(),
            project: "htui".to_owned(),
            kind: Some("FEAT".to_owned()),
            title: "t".to_owned(),
            status: DraftStatus::Pending,
            item: None,
            reason: None,
            author: Author::Person,
        };
        let note = |body: String| NoteView {
            at: DateTime::UNIX_EPOCH,
            author: Author::Person,
            body,
            truncated: false,
        };
        let mut view = ItemView {
            key: "ANA-2".to_owned(),
            project: "htui".to_owned(),
            title: "a title".to_owned(),
            title_truncated: false,
            status: Status::Open,
            state: ItemState::of(Status::Open, None),
            resolution: None,
            body: "b".repeat(ITEM_BODY_BYTES),
            body_truncated: false,
            links: Vec::new(),
            links_truncated: false,
            document_links: Vec::new(),
            document_links_truncated: false,
            documents: Vec::new(),
            documents_truncated: false,
            notes: vec![note("n".repeat(6 * 1024)), note("o".repeat(6 * 1024))],
            notes_next: None,
            runs: Vec::new(),
            runs_next: None,
            drafts: vec![draft],
            drafts_truncated: false,
            from_draft: None,
            requirement_drafts: (1..=crate::model::REQUIREMENT_DRAFTS_PER_RUN)
                .map(requirement_draft)
                .collect(),
            requirement_drafts_truncated: false,
            status_requests: Vec::new(),
            status_requests_truncated: false,
        };
        assert!(
            json_len(&view) > READ_BUDGET,
            "the item starts past the budget"
        );
        fit_item(&mut view, &[]);
        assert!(json_len(&view) <= READ_BUDGET, "{} bytes", json_len(&view));
        assert!(view.requirement_drafts_truncated);
        assert!(
            !view.requirement_drafts.is_empty()
                && view.requirement_drafts.len() < crate::model::REQUIREMENT_DRAFTS_PER_RUN,
            "{} requirement drafts kept",
            view.requirement_drafts.len()
        );
        assert_eq!(
            view.requirement_drafts[0].draft, "draft:1",
            "the tail goes, the first stay"
        );
        assert_eq!(
            view.drafts.len(),
            1,
            "no item draft goes while a requirement draft can"
        );
        assert!(!view.drafts_truncated);
        assert_eq!(view.notes.len(), 2, "no note goes either");
        let json = serde_json::to_value(&view).expect("json");
        assert_eq!(json["requirement_drafts_truncated"], true);
    }

    /// MOD-112 M5 D10: a run's 20 drafts with 256-byte titles fit beside an item already at the
    /// read budget; nothing new is shed.
    #[tokio::test]
    async fn item_read_with_twenty_drafts_stays_within_the_read_budget() {
        let store = MemStore::demo();
        let item = WriteStore::mint_item(
            &store,
            new_item(
                ids::PROJECT_HTUI,
                ids::KIND_HTUI_FEAT,
                &"b".repeat(20 * 1024),
            ),
        )
        .await
        .expect("an item");
        for n in 0..30 {
            WriteStore::add_note(&store, new_note(item.id, "n".repeat(4 * 1024), n))
                .await
                .expect("a note");
        }
        let (steps, fence) = leased_steps(&store, item.id, 1).await;
        let title = format!("{}w", "word ".repeat(51));
        assert_eq!(title.len(), crate::model::DRAFT_TITLE_MAX);
        let mut run = None;
        for _ in 0..crate::model::DRAFTS_PER_RUN {
            let draft = propose(
                &store,
                fence,
                new_draft(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, &title, steps[0]),
            )
            .await;
            run = Some(draft.run_id);
        }
        let reach = reach(&store, ids::PROJECT_HTUI, None).await;
        let view = whole(
            item_read_for(&store, &reach, item.id, None, run)
                .await
                .expect("whole"),
        );
        assert_eq!(view.drafts.len(), crate::model::DRAFTS_PER_RUN);
        assert!(view.drafts.iter().all(|draft| draft.title == title));
        let bytes = serde_json::to_vec(&view).expect("json").len();
        assert!(bytes <= READ_BUDGET, "{bytes} bytes");
    }

    /// MOD-154 D5: `item_read_for` with the session's run lists that run's status requests, ordered
    /// by `(created_at, id)`, of every status; another run's are never listed, and without a run
    /// (`item_read`) or on cursor pages none.
    #[tokio::test]
    async fn item_read_lists_the_own_runs_status_requests_only() {
        let store = MemStore::demo();
        let feat =
            WriteStore::mint_item(&store, new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, ""))
                .await
                .expect("an item");
        WriteStore::add_note(&store, new_note(feat.id, "n".repeat(17 * 1024), 0))
            .await
            .expect("note 1");
        WriteStore::add_note(&store, new_note(feat.id, "m".repeat(1024), 1))
            .await
            .expect("note 2");
        let (a, fence_a) = leased_steps(&store, feat.id, 1).await;
        let accepted_blocked = DraftStore::propose_status_request(
            &store,
            fence_a,
            NewStatusRequest {
                id: StatusRequestId::new(),
                requested_status: Status::Blocked,
                resolution: None,
                reason: "waiting on upstream".to_owned(),
                step: a[0],
            },
        )
        .await
        .expect("accepted blocked proposal");
        DraftStore::accept_status_request(&store, accepted_blocked.id, ids::USER)
            .await
            .expect("accept blocked");
        let accepted_open = DraftStore::propose_status_request(
            &store,
            fence_a,
            NewStatusRequest {
                id: StatusRequestId::new(),
                requested_status: Status::Open,
                resolution: None,
                reason: "unblocked now".to_owned(),
                step: a[0],
            },
        )
        .await
        .expect("accepted open proposal");
        DraftStore::accept_status_request(&store, accepted_open.id, ids::USER)
            .await
            .expect("accept open");
        let rejected = DraftStore::propose_status_request(
            &store,
            fence_a,
            NewStatusRequest {
                id: StatusRequestId::new(),
                requested_status: Status::Closed,
                resolution: Some(Resolution::Superseded),
                reason: "FEAT-1 covers it".to_owned(),
                step: a[0],
            },
        )
        .await
        .expect("rejected proposal");
        DraftStore::reject_status_request(
            &store,
            rejected.id,
            ids::USER,
            Some("still open".to_owned()),
        )
        .await
        .expect("reject");
        let pending = DraftStore::propose_status_request(
            &store,
            fence_a,
            NewStatusRequest {
                id: StatusRequestId::new(),
                requested_status: Status::Blocked,
                resolution: None,
                reason: "another check".to_owned(),
                step: a[0],
            },
        )
        .await
        .expect("pending");
        WriteStore::fail_run(&store, pending.run_id, "ended", Utc::now())
            .await
            .expect("run A ends");

        let (b, fence_b) = leased_steps(&store, feat.id, 1).await;
        let other = DraftStore::propose_status_request(
            &store,
            fence_b,
            NewStatusRequest {
                id: StatusRequestId::new(),
                requested_status: Status::Blocked,
                resolution: None,
                reason: "run b's".to_owned(),
                step: b[0],
            },
        )
        .await
        .expect("other run");
        assert_ne!(pending.run_id, other.run_id);

        let reach = reach(&store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await;
        let own = whole(
            item_read_for(&store, &reach, feat.id, None, Some(pending.run_id))
                .await
                .expect("the item"),
        );
        let author = json!({"by": "agent", "phase": "implement", "attempt": 1, "agent": "claude"});
        let own_json = serde_json::to_value(&own).expect("json");
        assert_eq!(
            own_json["status_requests"],
            json!([
                {"request_id": accepted_blocked.id, "requested_status": "blocked",
                 "status": "accepted", "author": author},
                {"request_id": accepted_open.id, "requested_status": "open",
                 "status": "accepted", "author": author},
                {"request_id": rejected.id, "requested_status": "closed",
                 "resolution": "superseded", "status": "rejected", "reason": "still open",
                 "author": author},
                {"request_id": pending.id, "requested_status": "blocked", "status": "pending",
                 "author": author},
            ])
        );
        assert!(own_json.get("status_requests_truncated").is_none());

        let theirs = whole(
            item_read_for(&store, &reach, feat.id, None, Some(other.run_id))
                .await
                .expect("the item"),
        );
        assert_eq!(theirs.status_requests.len(), 1);
        assert_eq!(theirs.status_requests[0].request_id, other.id);

        let plain = whole(
            item_read(&store, &reach, feat.id, None)
                .await
                .expect("the item"),
        );
        assert!(plain.status_requests.is_empty());
        let plain_json = serde_json::to_value(&plain).expect("json");
        assert!(
            plain_json.get("status_requests").is_none(),
            "absent when empty: {plain_json}"
        );

        let notes_cursor = own.notes_next.as_deref().expect("notes_next");
        let notes_page = item_read_for(
            &store,
            &reach,
            feat.id,
            Some(notes_cursor),
            Some(pending.run_id),
        )
        .await
        .expect("notes page");
        let notes_json = serde_json::to_value(&notes_page).expect("json");
        assert!(notes_json.get("status_requests").is_none());
    }

    /// MOD-154 D5: an item past the budget sheds its own run's status requests from the end,
    /// marked `status_requests_truncated`, before any requirement draft, item draft, or note goes.
    #[test]
    fn fit_item_sheds_status_requests_before_requirement_drafts_drafts_and_notes() {
        let status_request = |n: usize| StatusRequestView {
            request_id: StatusRequestId::from(Uuid::from_u128(n as u128 + 1)),
            requested_status: Status::Blocked,
            resolution: None,
            status: DraftStatus::Rejected,
            reason: Some("r".repeat(crate::model::draft::DRAFT_REASON_MAX)),
            author: Author::Person,
        };
        let requirement_draft = RequirementDraftView {
            draft: "draft:98".to_owned(),
            kind: RequirementDraftOp::Withdraw,
            scope: "htui".to_owned(),
            key: Some("R-ENT-1".to_owned()),
            version: Some(1),
            status: DraftStatus::Pending,
            keys: Vec::new(),
            version_written: None,
            reason: None,
            author: Author::Person,
        };
        let draft = DraftView {
            draft: "draft:99".to_owned(),
            project: "htui".to_owned(),
            kind: Some("FEAT".to_owned()),
            title: "t".to_owned(),
            status: DraftStatus::Pending,
            item: None,
            reason: None,
            author: Author::Person,
        };
        let note = |body: String| NoteView {
            at: DateTime::UNIX_EPOCH,
            author: Author::Person,
            body,
            truncated: false,
        };
        let mut view = ItemView {
            key: "ANA-2".to_owned(),
            project: "htui".to_owned(),
            title: "a title".to_owned(),
            title_truncated: false,
            status: Status::Open,
            state: ItemState::of(Status::Open, None),
            resolution: None,
            body: "b".repeat(ITEM_BODY_BYTES),
            body_truncated: false,
            links: Vec::new(),
            links_truncated: false,
            document_links: Vec::new(),
            document_links_truncated: false,
            documents: Vec::new(),
            documents_truncated: false,
            notes: vec![note("n".repeat(8 * 1024)), note("o".repeat(8 * 1024))],
            notes_next: None,
            runs: Vec::new(),
            runs_next: None,
            drafts: vec![draft],
            drafts_truncated: false,
            from_draft: None,
            requirement_drafts: vec![requirement_draft],
            requirement_drafts_truncated: false,
            status_requests: (0..crate::model::STATUS_REQUESTS_PER_RUN)
                .map(status_request)
                .collect(),
            status_requests_truncated: false,
        };
        assert!(
            json_len(&view) > READ_BUDGET,
            "the item starts past the budget"
        );
        fit_item(&mut view, &[]);
        assert!(json_len(&view) <= READ_BUDGET, "{} bytes", json_len(&view));
        assert!(view.status_requests_truncated);
        assert!(
            !view.status_requests.is_empty()
                && view.status_requests.len() < crate::model::STATUS_REQUESTS_PER_RUN,
            "{} status requests kept",
            view.status_requests.len()
        );
        assert_eq!(
            view.status_requests[0].request_id,
            StatusRequestId::from(Uuid::from_u128(1)),
            "the tail goes, the first stay"
        );
        assert_eq!(
            view.requirement_drafts.len(),
            1,
            "no requirement draft goes while a status request can"
        );
        assert!(!view.requirement_drafts_truncated);
        assert_eq!(view.drafts.len(), 1);
        assert!(!view.drafts_truncated);
        assert_eq!(view.notes.len(), 2);
        let json = serde_json::to_value(&view).expect("json");
        assert_eq!(json["status_requests_truncated"], true);
    }
}
