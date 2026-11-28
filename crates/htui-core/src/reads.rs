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
mod tests;
