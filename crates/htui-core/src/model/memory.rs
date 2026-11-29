//! Project memory entries (MOD-163 M1, plan D1-D6; `R-ENT-13`, ANA-38 §4.6): the row, its
//! revisions, the write arguments, and [`MemorySubject`] / [`MemoryBody`], the only way prose
//! reaches the store (`R-ID-7`). Not mirrored (plan D7).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::hierarchy::Project;
use crate::model::ids::{
    AgentId, BoxId, ItemId, MemoryEntryId, ProjectId, RepoId, RequirementId, RunId, StepId, UserId,
};
use crate::scrub::{Scrubber, Unmasked};

/// `memory_entry.subject`'s cap in characters (`char_length`), the CHECK's upper bound (plan D5).
pub const MEMORY_SUBJECT_MAX: usize = 120;

/// `memory_entry.body`'s cap in characters (plan D5).
pub const MEMORY_BODY_MAX: usize = 2000;

/// MOD-164 D4: how many entries one capture step may write (`memory_entry.step_id`'s count).
pub const MEMORY_RUN_WRITE_CAP: u32 = 3;

/// MOD-166 D1: how many paths one pin holds (`chk_memory_entry_pin`'s upper bound).
pub const MEMORY_PIN_PATHS_MAX: usize = 5;

/// MOD-166 D1: how many requirement stamps one entry holds (`chk_memory_entry_stamps`).
pub const MEMORY_STAMPS_MAX: usize = 5;

/// MOD-166 M2 D4: the longest `memory_entry.suspect_note`, in characters, after scrubbing.
pub const MEMORY_SUSPECT_NOTE_MAX: usize = 300;

/// MOD-166 D2: the longest pin path [`normalise_pin_path`] keeps, in bytes.
pub const MEMORY_PIN_PATH_MAX_BYTES: usize = 512;

/// MOD-166 M3 D2: the most runs [`WriteStore::memory_showings`] answers.
///
/// [`WriteStore::memory_showings`]: crate::store::WriteStore::memory_showings
pub const MEMORY_SHOWINGS_MAX: usize = 10;

/// MOD-166 M3 D2: how many of the project's newest runs [`WriteStore::memory_showings`] looks
/// through, by `(queued_at DESC, id DESC)`; a run older than those is never scanned.
///
/// [`WriteStore::memory_showings`]: crate::store::WriteStore::memory_showings
pub const MEMORY_SHOWINGS_SCAN_RUNS: usize = 200;

str_enum!(
    /// `memory_entry.kind` (MOD-163 plan D1).
    MemoryKind {
        /// A standing fact about the project.
        Fact => "fact",
        /// A decision taken, and why.
        Decision => "decision",
        /// A trap and how to step around it.
        Gotcha => "gotcha",
        /// What a failure taught, and the fix.
        Lesson => "lesson",
    }
);

str_enum!(
    /// Whose memory an entry is, as the knowledge index records it (MOD-167 M1 S4): the payload's
    /// `scope`. There is no global variant yet; MOD-168 adds it.
    MemoryScope {
        /// An entry of an ordinary project.
        Project => "project",
        /// An entry of a workspace's scope row (MOD-147).
        Workspace => "workspace",
    }
);

impl MemoryScope {
    /// The scope of an entry of `project`: [`Self::Workspace`] exactly when the row is a
    /// workspace's scope row ([`Project::owner_workspace_id`] is set), else [`Self::Project`].
    #[must_use]
    pub const fn of(project: &Project) -> Self {
        if project.owner_workspace_id.is_some() {
            Self::Workspace
        } else {
            Self::Project
        }
    }
}

str_enum!(
    /// `memory_entry.state` (MOD-163 plan D1, D4). `active` and `suspect` are **live**: at most one
    /// live entry per folded subject per project. `superseded` and `retired` are closed: no amend,
    /// retire or supersede. MOD-166's freshness sweep sets `suspect`.
    MemoryState {
        /// In force.
        Active => "active",
        /// In force but doubted (MOD-166's freshness sweep): [`MemoryFreshness::suspect`] says why.
        Suspect => "suspect",
        /// Replaced by `superseded_by` (plan D6).
        Superseded => "superseded",
        /// Retired by a person.
        Retired => "retired",
    }
);

impl MemoryState {
    /// Plan D4: `active | suspect`, the states the live-subject index covers and the only ones a
    /// writer moves.
    #[must_use]
    pub const fn is_live(self) -> bool {
        matches!(self, Self::Active | Self::Suspect)
    }
}

str_enum!(
    /// Who wrote a memory entry: `memory_entry.source` (MOD-164 D1), and what a run snapshot
    /// records (MOD-163 D15).
    MemorySource {
        /// A person: the Settings pane, the CLI or the MCP note tool.
        Person => "person",
        /// A run's capture step (MOD-164).
        Run => "run",
    }
);

impl MemorySource {
    /// The `trust` attribute the memory section renders (D15): `person-written` for a person's
    /// entry, `model-written` for a run's (MOD-164 D2). A person-trusted entry renders
    /// `person-trusted` instead, whoever wrote it ([`SnapshotMemoryEntry::trusted`], MOD-166 M3
    /// D1); not `pinned`, since a pin names paths and the prompt must not call an entry pinned
    /// that is not.
    #[must_use]
    pub const fn trust(self) -> &'static str {
        match self {
            Self::Person => "person-written",
            Self::Run => "model-written",
        }
    }

    /// The `trust` an entry written by `self` carries (MOD-166 M3 D1): `person-trusted` when a
    /// person marked it `trusted`, whoever wrote it, else [`trust`](Self::trust). The one rule the
    /// prompt's `trust="…"` attribute and a memory search hit both follow.
    #[must_use]
    pub const fn trust_label(self, trusted: bool) -> &'static str {
        if trusted {
            PERSON_TRUSTED
        } else {
            self.trust()
        }
    }
}

/// MOD-166 M3 D1: the `trust` label of an entry a person marked trusted, whoever wrote it. Not
/// `pinned`: a pin names paths, and the prompt must not call an entry pinned when it is not.
const PERSON_TRUSTED: &str = "person-trusted";

str_enum!(
    /// Why an entry was last doubted: `memory_entry.suspect_reason` (MOD-166 D1).
    SuspectReason {
        /// A pinned path changed since the pinned commit.
        Pin => "pin",
        /// A stamped requirement moved past its stamped version, or was deleted.
        Requirement => "requirement",
        /// The prompts that showed the entry failed too often.
        Usage => "usage",
    }
);

/// One memory entry as a run froze it at `StartRun` (MOD-163 D11): a **copy of the text**, so a
/// retry or a resume renders the same bytes after the entry is amended or retired (`R-PRM-1`).
/// No `deny_unknown_fields` (blueprint P-15): an entry a later builder wrote with **new fields**
/// still decodes here. A new [`MemorySource`] or [`MemoryKind`] variant does not: it fails to
/// decode, so it ships with the migration that introduces it, and an older build then refuses to
/// connect to the newer schema (`applied_state`'s "schema is newer than this htui"). A variant
/// shipped without a migration must bump [`GraphSnapshot::V`], so an older reader answers a
/// clean `SnapshotVersion` instead of a decode error.
///
/// [`GraphSnapshot::V`]: crate::model::GraphSnapshot::V
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotMemoryEntry {
    /// `memory_entry.id`; recorded in `trim_record.memory.shown`, never rendered.
    pub id: MemoryEntryId,
    /// `memory_entry.version` at run start; recorded, never rendered.
    pub version: i32,
    /// The kind, rendered as `kind="…"`.
    pub kind: MemoryKind,
    /// The subject, rendered through `render::attr`.
    pub subject: String,
    /// The body, rendered verbatim (LF-normalised).
    pub body: String,
    /// Who wrote it; `trust` derives from it unless `trusted`.
    pub source: MemorySource,
    /// MOD-166 M3 D1: a person marked the entry trusted ([`MemoryFreshness::trusted`]) when the
    /// run froze it, so `trust` renders `person-trusted`. Left out of the JSON when `false`, so an
    /// untrusted entry serialises to the bytes it had before M3, and a snapshot frozen before M3
    /// decodes as untrusted (A6).
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub trusted: bool,
}

impl SnapshotMemoryEntry {
    /// Freezes `entry` (D11): its id, version, kind, text and trust mark, with `source`.
    #[must_use]
    pub fn freeze(entry: &MemoryEntry, source: MemorySource) -> Self {
        Self {
            id: entry.id,
            version: entry.version,
            kind: entry.kind,
            subject: entry.subject.clone(),
            body: entry.body.clone(),
            source,
            trusted: entry.freshness.trusted,
        }
    }
}

/// `GraphSnapshot.memory` (MOD-163 D11): the project's memory as it stood at `StartRun`, already
/// selected under the cap. Outside `topology_v2`, so no `V` bump and no `SnapshotTampered`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotMemory {
    /// The estimator id the cap was measured with (`"chars-v2"`), so a later per-model estimator
    /// cannot drift silently.
    pub estimator: String,
    /// How many active entries the project had at run start (the left-out line's denominator).
    pub total: u32,
    /// The entries that fit the cap, in render order (`updated_at DESC, id ASC`).
    pub entries: Vec<SnapshotMemoryEntry>,
    /// Knowledge search was configured when the run resolved (MOD-167 D7), so the left-out line
    /// points at `search_concepts`. Left out of the JSON when `false`, so a snapshot frozen
    /// without search keeps its bytes, and one frozen before MOD-167 decodes as `false`.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub searchable: bool,
}

/// Plan D4: the fold `uq_memory_entry_live_subject` compares by, Postgres's
/// `lower(btrim(subject))`. `btrim` strips spaces only, so this is `trim_matches(' ')` then
/// `to_lowercase()`, not `trim()`.
///
/// The two folds agree on ASCII only under a non-Turkic database locale: Postgres's `lower()`
/// follows the database's `LC_CTYPE`, and under a Turkish or Azerbaijani one (`tr`, `az`)
/// `lower('I')` is `ı` (U+0131), where this answers `i`. Outside ASCII they may differ under any
/// locale (Unicode's case tables here, the locale's there). So `MemStore` and `PgStore` can
/// disagree on whether two subjects clash; [`RequirementFilter::text`]'s case folding carries the
/// same caveat (blueprint P-16).
///
/// [`RequirementFilter::text`]: crate::model::RequirementFilter::text
#[must_use]
pub fn memory_subject_key(subject: &str) -> String {
    subject.trim_matches(' ').to_lowercase()
}

/// MOD-166 D2: `raw` as a pin path, or `None` when it is not one. The text is trimmed and loses
/// any leading `./`; what is left must be non-empty, relative (no leading `/`), free of `\` and
/// NUL, made of non-empty segments none of which is `.` or `..`, and at most
/// [`MEMORY_PIN_PATH_MAX_BYTES`] bytes. The capture parse, both stores and M3's person pins all
/// go through it.
#[must_use]
pub fn normalise_pin_path(raw: &str) -> Option<String> {
    let mut path = raw.trim();
    while let Some(rest) = path.strip_prefix("./") {
        path = rest;
    }
    let refused = path.is_empty()
        || path.len() > MEMORY_PIN_PATH_MAX_BYTES
        || path.starts_with('/')
        || path.contains(['\\', '\0'])
        || path
            .split('/')
            .any(|segment| matches!(segment, "" | "." | ".."));
    (!refused).then(|| path.to_owned())
}

/// A row of `memory_entry` (plan D1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryEntry {
    /// `memory_entry.id`, client-minted (UUIDv7).
    pub id: MemoryEntryId,
    /// `memory_entry.project_id`.
    pub project_id: ProjectId,
    /// `memory_entry.kind`.
    pub kind: MemoryKind,
    /// `memory_entry.subject`: trimmed, scrubbed, 1..=[`MEMORY_SUBJECT_MAX`] characters.
    pub subject: String,
    /// `memory_entry.body`: trimmed, scrubbed, 1..=[`MEMORY_BODY_MAX`] characters.
    pub body: String,
    /// `memory_entry.state`.
    pub state: MemoryState,
    /// `memory_entry.version`: the compare-and-set token (plan D3, ANA-9 §4.2).
    pub version: i32,
    /// `memory_entry.confirmed_at`: when the text was last written or confirmed (plan D3). Create
    /// and amend set it; retire and supersede leave it.
    ///
    /// After an amend `confirmed_at <= updated_at`, and the two are not comparable for equality:
    /// Postgres stamps `confirmed_at` with `now()` (transaction start) and `updated_at` with the
    /// trigger's `clock_timestamp()`, so there it is strictly less; `MemStore` stamps both from one
    /// clock reading, so there they are equal. No reader may compare them for equality, e.g. to
    /// tell an amend from a retire (blueprint P-15).
    pub confirmed_at: DateTime<Utc>,
    /// `memory_entry.superseded_by`: the entry that replaced this one. `Some` only on a
    /// `superseded` entry. `None` on a superseded entry whose successor was deleted
    /// (`ON DELETE SET NULL`), which M1 cannot reach.
    pub superseded_by: Option<MemoryEntryId>,
    /// `memory_entry.created_by` (a person in M1, plan D9).
    pub created_by: UserId,
    /// `memory_entry.created_at`.
    pub created_at: DateTime<Utc>,
    /// `memory_entry.updated_at`.
    pub updated_at: DateTime<Utc>,
    /// `memory_entry.source` (MOD-164 D1): a person's entry or a run's.
    pub source: MemorySource,
    /// The writing run's provenance (MOD-164 D2): `Some` iff `source` is [`MemorySource::Run`].
    pub provenance: Option<RunProvenance>,
    /// `memory_entry.evidence` (MOD-164 D2): the quotes a run's entry rests on; `None` on a
    /// person's entry.
    pub evidence: Option<MemoryEvidence>,
    /// `memory_entry.shown_*` (MOD-164 D5).
    pub usage: MemoryUsage,
    /// MOD-166 D2: trust, suspicion, pin, requirement stamps and usage baseline. Defaults to
    /// empty, so an entry serialised before MOD-166 still decodes.
    #[serde(default)]
    pub freshness: MemoryFreshness,
}

/// Where a run's entry came from (MOD-164 D2): `memory_entry.run_id`, `step_id`, `item_id`,
/// `agent_id`, `model` and `commit_hash`. Every field is an `Option` because each foreign key is
/// `ON DELETE SET NULL`, and a run may have landed no commit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunProvenance {
    /// `memory_entry.run_id`: the run whose capture step wrote the entry.
    pub run_id: Option<RunId>,
    /// `memory_entry.step_id`: the capture step.
    pub step_id: Option<StepId>,
    /// `memory_entry.item_id`: the item the run worked on.
    pub item_id: Option<ItemId>,
    /// `memory_entry.agent_id`: the agent that ran the capture step.
    pub agent_id: Option<AgentId>,
    /// `memory_entry.model`: the model the capture step ran on.
    pub model: Option<String>,
    /// `memory_entry.commit_hash`: the newest commit the run landed, stamped by htui.
    pub commit: Option<String>,
}

/// `memory_entry.evidence` (MOD-164 D2): the verbatim quotes from the run's steps a run's entry
/// rests on, stored as JSONB `{"citations":[{"step_id","quote"}]}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEvidence {
    /// One per quoted passage, in the order the capture step cited them.
    pub citations: Vec<MemoryCitation>,
}

/// One quote of [`MemoryEvidence`]: a passage of one step's evidence block (MOD-164 D2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryCitation {
    /// The step whose evidence block holds the quote.
    pub step_id: StepId,
    /// The quote, verbatim and scrubbed.
    pub quote: String,
}

/// `memory_entry.shown_steps`, `shown_done` and `shown_failed` (MOD-164 D5): how many finished
/// steps' prompts showed the entry, and how many of those ended done or failed. Written once per
/// run by `finish_run`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryUsage {
    /// `memory_entry.shown_steps`.
    pub shown: i32,
    /// `memory_entry.shown_done`.
    pub done: i32,
    /// `memory_entry.shown_failed`.
    pub failed: i32,
}

/// MOD-166 D2: what the freshness sweep reads and writes on an entry (`memory_entry`'s 0046
/// columns).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryFreshness {
    /// `memory_entry.trusted`: a person marked the entry trusted.
    pub trusted: bool,
    /// `memory_entry.person_touched` (D3): a person amended, re-confirmed or trusted the entry,
    /// so a capture never supersedes it and the sweep never auto-retires it.
    pub person_touched: bool,
    /// `memory_entry.suspect_reason` and `suspect_since`: `Some` on a suspect entry, `None` on an
    /// active one, and kept on a closed one for audit.
    pub suspect: Option<MemorySuspicion>,
    /// `memory_entry.suspect_note` (MOD-166 M2 D3, D4): why a re-validation turn declined to act
    /// on this suspect entry, at most [`MEMORY_SUSPECT_NOTE_MAX`] characters. `Some` keeps the
    /// entry out of the next turn's candidates; any other revise clears it. Defaults to `None`,
    /// so a value serialised before M2 still decodes.
    #[serde(default)]
    pub suspect_note: Option<String>,
    /// `memory_entry.pin_*`: `None` when unpinned.
    pub pin: Option<MemoryPin>,
    /// `memory_entry.requirement_stamps`: at most [`MEMORY_STAMPS_MAX`].
    pub stamps: Vec<RequirementStamp>,
    /// `memory_entry.baseline_shown` and `baseline_failed`: the usage counters at the last amend
    /// or re-confirm, or at 0046's deploy.
    pub baseline: MemoryBaseline,
}

/// The usage counters the freshness sweep's demotion counts from (MOD-166 D2, D5):
/// `memory_entry.baseline_shown` and `baseline_failed`. `done` plays no part in demotion and has
/// no baseline.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryBaseline {
    /// `memory_entry.baseline_shown`: `shown_steps` when the baseline was set.
    pub shown: i32,
    /// `memory_entry.baseline_failed`: `shown_failed` when the baseline was set.
    pub failed: i32,
}

impl From<MemoryBaseline> for MemoryUsage {
    /// The baseline as counters, `done` 0.
    fn from(baseline: MemoryBaseline) -> Self {
        Self {
            shown: baseline.shown,
            done: 0,
            failed: baseline.failed,
        }
    }
}

/// Why and since when an entry is doubted (MOD-166 D2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySuspicion {
    /// `memory_entry.suspect_reason`.
    pub reason: SuspectReason,
    /// `memory_entry.suspect_since`.
    pub since: DateTime<Utc>,
}

/// The commit and paths an entry was true at (MOD-166 D2, D7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryPin {
    /// `memory_entry.pin_repo_id`: `None` once that repo is deleted, which reads as a stale pin.
    pub repo_id: Option<RepoId>,
    /// `memory_entry.pin_commit`.
    pub commit: String,
    /// `memory_entry.pin_paths`: 1..=[`MEMORY_PIN_PATHS_MAX`], each [`normalise_pin_path`]'s.
    pub paths: Vec<String>,
    /// `memory_entry.pin_box_id`: the box that pinned the entry (D7); `None` once it is deleted.
    pub box_id: Option<BoxId>,
}

/// One element of `memory_entry.requirement_stamps` (MOD-166 D2): a requirement the entry rests
/// on, as it stood when the entry was written or confirmed. Its serde shape is the JSONB's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequirementStamp {
    /// The requirement's id.
    pub requirement_id: RequirementId,
    /// Its key (`R-<AREA>-<N>`) at the time.
    pub key: String,
    /// Its version at the time.
    pub version: i32,
}

/// A pin a writer asks for (MOD-166 D2): the store stamps the box.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewMemoryPin {
    /// The repo the commit and paths are in.
    pub repo_id: RepoId,
    /// The commit the entry was true at.
    pub commit: String,
    /// 1..=[`MEMORY_PIN_PATHS_MAX`] paths, each [`normalise_pin_path`]'s.
    pub paths: Vec<String>,
}

/// A row of `memory_entry_revision`: the entry as it stood at `version`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryRevision {
    /// `memory_entry_revision.entry_id`.
    pub entry_id: MemoryEntryId,
    /// `memory_entry_revision.version`.
    pub version: i32,
    /// `memory_entry_revision.kind`.
    pub kind: MemoryKind,
    /// `memory_entry_revision.subject`.
    pub subject: String,
    /// `memory_entry_revision.body`.
    pub body: String,
    /// `memory_entry_revision.state`.
    pub state: MemoryState,
    /// `memory_entry_revision.author_id`: `None` only on a revision the freshness sweep wrote
    /// (MOD-166 Q1, `chk_memory_entry_revision_author`).
    pub author_id: Option<UserId>,
    /// `memory_entry_revision.box_id`.
    pub box_id: Option<BoxId>,
    /// `memory_entry_revision.reason`: `created`, `amended`, `retired`, `superseded`, or one of
    /// MOD-166's (no CHECK, like `requirement_revision.reason`).
    pub reason: String,
    /// `memory_entry_revision.created_at`.
    pub created_at: DateTime<Utc>,
}

/// Arguments of [`WriteStore::create_memory_entry`](crate::store::WriteStore::create_memory_entry)
/// and the new half of
/// [`WriteStore::supersede_memory_entry`](crate::store::WriteStore::supersede_memory_entry). No
/// serde (plan D2, blueprint P-9): the text is a [`MemorySubject`] and a [`MemoryBody`], so nothing
/// builds one by decoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMemoryEntry {
    /// Client-minted id (`MemoryEntryId::new()`).
    pub id: MemoryEntryId,
    /// The kind.
    pub kind: MemoryKind,
    /// The checked subject.
    pub subject: MemorySubject,
    /// The checked body.
    pub body: MemoryBody,
    /// `memory_entry.created_by`, and the `author_id` of revision 1 (and of the old entry's
    /// `superseded` revision on a supersede).
    pub created_by: UserId,
    /// `box_id` of those revisions.
    pub box_id: Option<BoxId>,
}

/// The edit of [`WriteStore::amend_memory_entry`](crate::store::WriteStore::amend_memory_entry):
/// `None` leaves a column as it is. All three `None` re-confirms the entry (a new revision and
/// `confirmed_at` = now, plan D3). The revision's reason is always `amended`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryPatch {
    /// New kind.
    pub kind: Option<MemoryKind>,
    /// New subject.
    pub subject: Option<MemorySubject>,
    /// New body.
    pub body: Option<MemoryBody>,
    /// The revision's `author_id`.
    pub author_id: UserId,
    /// The revision's `box_id`.
    pub box_id: Option<BoxId>,
}

/// Result of an amend or a retire (plan D6): the edit landed, or someone else committed first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MemoryUpdate {
    /// The compare-and-set matched; this is the new head.
    Updated(MemoryEntry),
    /// The compare-and-set found a different version. Nothing was written.
    Diverged {
        /// The row as it is now.
        head: MemoryEntry,
        /// The revision at the version the caller edited from.
        ancestor: MemoryRevision,
    },
}

/// Result of a supersede (plan D4 "replace", D6).
#[derive(Debug, Clone, PartialEq)]
#[expect(
    clippy::large_enum_variant,
    reason = "one is built per supersede and matched straight away; MOD-166's freshness made \
              `MemoryEntry` larger than a revision, and boxing the pair would buy an allocation \
              per write to shrink a value nothing keeps (as `RunMemoryWrite`)"
)]
pub enum MemorySupersede {
    /// One transaction: `old` is now `superseded` with `superseded_by = new.id`; `new` is live
    /// at version 1 in `old`'s project.
    Superseded {
        /// The old entry's new head.
        old: MemoryEntry,
        /// The new entry.
        new: MemoryEntry,
    },
    /// The old entry's compare-and-set found a different version. Nothing was written, the new
    /// entry included.
    Diverged {
        /// The old entry as it is now.
        head: MemoryEntry,
        /// Its revision at the version the caller edited from.
        ancestor: MemoryRevision,
    },
}

/// Arguments of [`WriteStore::write_run_memory`](crate::store::WriteStore::write_run_memory)
/// (MOD-164 D4). No serde, as [`NewMemoryEntry`]: the text is checked on the way in. The
/// provenance is not here: the store stamps it from the step's and the run's rows, never from
/// the model's answer. `commit` is the engine's (the run's newest landed commit), never the model's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRunMemory {
    /// Client-minted id (`MemoryEntryId::new()`).
    pub id: MemoryEntryId,
    /// The kind.
    pub kind: MemoryKind,
    /// The checked subject.
    pub subject: MemorySubject,
    /// The checked body.
    pub body: MemoryBody,
    /// The quotes the entry rests on, stored as `memory_entry.evidence`.
    pub evidence: MemoryEvidence,
    /// `memory_entry.commit_hash`.
    pub commit: Option<String>,
    /// The pin the capture asks for (MOD-166 D7), its paths already [`normalise_pin_path`]'s;
    /// the store stamps the pin's box from the run's lease.
    pub pin: Option<NewMemoryPin>,
    /// The requirement keys the capture names (MOD-166 D4 step 3b). The store keeps those the
    /// run's item cites and stamps them at their current version; the rest are dropped.
    pub requirements: Vec<String>,
    /// MOD-166 M2 A2: requirements whose current stamp the entry keeps whether or not the run's
    /// item cites them, an amend's old stamps (the item the re-validation runs for need not cite
    /// what the old entry rested on). The store looks each up (one that no longer exists is
    /// dropped) and appends it after the cited stamps; empty for a capture.
    pub carry_stamps: Vec<RequirementId>,
    /// MOD-166 M2 D3, D5: an amend's compare-and-set, the entry it replaces and the version it
    /// read at the row's start. `Some` makes the write a supersede of exactly that entry at
    /// exactly that version: any other live holder of the folded subject, a closed one or none
    /// is refused with
    /// [`MEMORY_SUPERSEDE_MOVED`](crate::store::MEMORY_SUPERSEDE_MOVED) and nothing is written.
    /// `None` (a capture) supersedes whatever run entry holds the subject, as before.
    pub supersedes: Option<(MemoryEntryId, i32)>,
}

/// Arguments of
/// [`WriteStore::reconfirm_memory_entry`](crate::store::WriteStore::reconfirm_memory_entry)
/// (MOD-166 D4): a person's re-confirm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryReconfirm {
    /// `Some` moves the pin to this commit (on the box `box_id`); `None` leaves the pin.
    pub pin_commit: Option<String>,
    /// The revision's `author_id`.
    pub author_id: UserId,
    /// The revision's `box_id`, and the pin's new box when `pin_commit` is `Some`.
    pub box_id: Option<BoxId>,
}

/// What [`WriteStore::set_memory_facts`](crate::store::WriteStore::set_memory_facts) does to
/// the entry's pin (MOD-166 M3 D3, review R1a F1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum MemoryPinChange {
    /// The pin stays exactly as stored: its repo, commit, paths and box. Nothing about it is
    /// checked, so a person who edits only the keys never moves their pin (no "false fresh" pin).
    #[default]
    Keep,
    /// The pin is cleared.
    Clear,
    /// The pin is replaced; the store checks its shape and repo and stamps its box from the
    /// call's `box_id`.
    Set(NewMemoryPin),
}

/// Arguments of
/// [`WriteStore::set_memory_facts`](crate::store::WriteStore::set_memory_facts) (MOD-166 M3
/// D3): a person's pin and requirement keys for their entry. The keys **replace** what the entry
/// holds (an empty `requirement_keys` clears the stamps); the pin moves as `pin` says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryFacts {
    /// What happens to the pin: kept, cleared, or replaced.
    pub pin: MemoryPinChange,
    /// The requirement keys (`R-<AREA>-<N>`) of the entry's project the entry rests on; the
    /// store trims them, drops repeats in order, and stamps each at the requirement's current
    /// id, key and version.
    pub requirement_keys: Vec<String>,
}

/// One run whose prompts showed an entry (MOD-166 M3 D2), as
/// [`WriteStore::memory_showings`](crate::store::WriteStore::memory_showings) answers it: the
/// run, its item, and how many of its steps showed the entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryShowing {
    /// `run.id`.
    pub run_id: RunId,
    /// `run.item_id`: `None` for a chat run.
    pub item_id: Option<ItemId>,
    /// The item's key (`item.key`), when the run has an item.
    pub item_key: Option<String>,
    /// `run.status` now.
    pub status: crate::model::RunStatus,
    /// `run.queued_at`.
    pub queued_at: DateTime<Utc>,
    /// The run's steps whose `trim_record.memory.shown` lists the entry.
    pub steps: i32,
    /// Of those, the steps whose status is `failed` (`finish_run`'s tally rule).
    pub failed: i32,
}

/// The answer a re-validation turn gives the store for one suspect entry, as
/// `WriteStore::revalidate_memory_entry` takes it (MOD-166 M2 D4). The author is the model, so
/// the revision's `author_id` is `NULL`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryRevalidation {
    /// The entry still holds: restamp, rebaseline, clear the suspicion and move the pin (as a
    /// person's re-confirm does), but leave `person_touched` and `trusted` as they are.
    Reconfirm {
        /// `Some` moves the pin to this commit; `None` leaves the pin (the engine could not read
        /// the repo, and a model never writes a "fresh" stamp it could not check).
        pin_commit: Option<String>,
    },
    /// The entry no longer holds: `suspect -> retired`. The store refuses it for a person's or a
    /// trusted entry (`MEMORY_NOT_MODEL_RETIRABLE`).
    Retire,
    /// The model would amend or retire an entry it may not (a person's, a trusted one, or one the
    /// amend could not be written for): the entry stays suspect, with this note.
    Decline {
        /// Why, scrubbed and capped at [`MEMORY_SUSPECT_NOTE_MAX`].
        note: SuspectNote,
    },
}

/// Result of [`WriteStore::write_run_memory`](crate::store::WriteStore::write_run_memory)
/// (MOD-164 D4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[expect(
    clippy::large_enum_variant,
    reason = "one is built per capture write and matched straight away; boxing the pair would buy \
              an allocation per write to shrink a value nothing keeps (the shape is plan D4's, \
              as `MemorySupersede`'s)"
)]
pub enum RunMemoryWrite {
    /// No live entry held the folded subject: the new entry is live at version 1.
    Created(MemoryEntry),
    /// A live run-written entry held the folded subject: it is now `superseded` naming the new
    /// entry, which is live at version 1.
    Superseded {
        /// The old entry's new head.
        old: MemoryEntry,
        /// The new entry.
        new: MemoryEntry,
    },
    /// A live person-written entry holds the folded subject. A run never replaces a person's
    /// entry; nothing was written.
    PersonHolds {
        /// The person's entry.
        existing: MemoryEntryId,
    },
    /// The step already wrote [`MEMORY_RUN_WRITE_CAP`] entries; nothing was written.
    CapReached {
        /// The cap, [`MEMORY_RUN_WRITE_CAP`].
        cap: u32,
    },
}

/// Plan D5 (`R-ID-7`): a subject, checked when built. The text is trimmed and must be non-empty
/// and free of NUL (Postgres `text` cannot hold one), then scrubbed fail-closed by the caller's
/// [`Scrubber`] (a known secret masked, credential-shaped text refused), and the **scrubbed** text
/// is then capped at [`MEMORY_SUBJECT_MAX`] characters (blueprint P-1). The DB CHECKs are the
/// backstop. `Debug` prints the length only; no `Display`, no serde (I-5, as
/// [`FollowUpText`](crate::model::FollowUpText)).
///
/// A distinct type from [`MemoryBody`] (blueprint P-13), so the cap a text was built under is
/// part of its type: a body-capped text does not type-check as a subject.
///
/// ```compile_fail,E0308
/// use htui_core::model::{MemoryBody, MemoryPatch};
///
/// fn subject_from_a_body(body: MemoryBody) -> MemoryPatch {
///     MemoryPatch { subject: Some(body), ..MemoryPatch::default() }
/// }
/// ```
///
/// ```compile_fail,E0308
/// use htui_core::model::{MemoryBody, MemorySubject};
///
/// fn subject_from_a_body(body: MemoryBody) -> MemorySubject {
///     body
/// }
/// ```
///
/// The same shape with a [`MemorySubject`] compiles:
///
/// ```
/// use htui_core::model::{MemoryPatch, MemorySubject};
///
/// fn subject_from_a_subject(subject: MemorySubject) -> MemoryPatch {
///     MemoryPatch { subject: Some(subject), ..MemoryPatch::default() }
/// }
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct MemorySubject(String);

impl MemorySubject {
    /// A subject: [`MEMORY_SUBJECT_MAX`] characters after scrubbing.
    ///
    /// # Errors
    /// [`MemoryTextError::Empty`] for an empty or whitespace-only text;
    /// [`MemoryTextError::Nul`] when the text holds a U+0000;
    /// [`MemoryTextError::Unmasked`] when `scrubber` leaves a credential-shaped leaf;
    /// [`MemoryTextError::TooLong`] `{ max: MEMORY_SUBJECT_MAX }` when the scrubbed text is longer.
    pub fn new(raw: &str, scrubber: &dyn Scrubber) -> Result<Self, MemoryTextError> {
        checked(raw, MEMORY_SUBJECT_MAX, scrubber).map(Self)
    }

    /// The checked text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The checked text, moved out.
    #[must_use]
    pub fn into_string(self) -> String {
        self.0
    }
}

impl core::fmt::Debug for MemorySubject {
    /// `MemorySubject { len: <bytes> }`, never the text.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("MemorySubject")
            .field("len", &self.0.len())
            .finish()
    }
}

/// Plan D5 (`R-ID-7`): a body, checked as a [`MemorySubject`] is but capped at
/// [`MEMORY_BODY_MAX`] characters after scrubbing. A distinct type (blueprint P-13): it never
/// stands where a subject is expected. `Debug` prints the length only; no `Display`, no serde.
///
/// ```compile_fail,E0308
/// use htui_core::model::{MemoryBody, MemorySubject};
///
/// fn body_from_a_subject(subject: MemorySubject) -> MemoryBody {
///     subject
/// }
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct MemoryBody(String);

impl MemoryBody {
    /// A body: [`MEMORY_BODY_MAX`] characters after scrubbing.
    ///
    /// # Errors
    /// As [`MemorySubject::new`], with `max: MEMORY_BODY_MAX`.
    pub fn new(raw: &str, scrubber: &dyn Scrubber) -> Result<Self, MemoryTextError> {
        checked(raw, MEMORY_BODY_MAX, scrubber).map(Self)
    }

    /// The checked text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The checked text, moved out.
    #[must_use]
    pub fn into_string(self) -> String {
        self.0
    }
}

impl core::fmt::Debug for MemoryBody {
    /// `MemoryBody { len: <bytes> }`, never the text.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("MemoryBody")
            .field("len", &self.0.len())
            .finish()
    }
}

/// MOD-166 M2 D4: a suspect note, checked as a [`MemoryBody`] is but capped at
/// [`MEMORY_SUSPECT_NOTE_MAX`] characters after scrubbing. A distinct type: it never stands where a
/// subject or a body is expected. `Debug` prints the length only; no `Display`, no serde.
#[derive(Clone, PartialEq, Eq)]
pub struct SuspectNote(String);

impl SuspectNote {
    /// A note: [`MEMORY_SUSPECT_NOTE_MAX`] characters after scrubbing.
    ///
    /// # Errors
    /// As [`MemorySubject::new`], with `max: MEMORY_SUSPECT_NOTE_MAX`.
    pub fn new(raw: &str, scrubber: &dyn Scrubber) -> Result<Self, MemoryTextError> {
        checked(raw, MEMORY_SUSPECT_NOTE_MAX, scrubber).map(Self)
    }

    /// The checked text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The checked text, moved out.
    #[must_use]
    pub fn into_string(self) -> String {
        self.0
    }
}

impl core::fmt::Debug for SuspectNote {
    /// `SuspectNote { len: <bytes> }`, never the text.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SuspectNote")
            .field("len", &self.0.len())
            .finish()
    }
}

/// The one path both text types are built through: trim, refuse empty, refuse a NUL, scrub
/// (fail-closed), then cap the scrubbed text at `max` characters.
fn checked(raw: &str, max: usize, scrubber: &dyn Scrubber) -> Result<String, MemoryTextError> {
    let text = raw.trim();
    if text.is_empty() {
        return Err(MemoryTextError::Empty);
    }
    // Postgres `text` cannot hold U+0000 (`22021`): refused here so `MemStore` cannot keep what
    // `PgStore` would fail as a backend error.
    if text.contains('\0') {
        return Err(MemoryTextError::Nul);
    }
    let mut value = Value::String(text.to_owned());
    scrubber
        .scrub(&mut value)
        .map_err(MemoryTextError::Unmasked)?;
    // A scrubber masks a string leaf in place; anything else is a scrubber fault, refused rather
    // than panicked on (nothing in this crate panics on input).
    let Value::String(scrubbed) = value else {
        return Err(MemoryTextError::Unmasked(Unmasked {
            path: String::new(),
            rule: "type_changed",
        }));
    };
    if scrubbed.chars().count() > max {
        return Err(MemoryTextError::TooLong { max });
    }
    Ok(scrubbed)
}

/// Why a text was not accepted (plan D5). Nothing reached a store.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MemoryTextError {
    /// Empty or whitespace-only.
    #[error("the text is empty")]
    Empty,
    /// Holds a U+0000, which Postgres `text` cannot store (`22021`).
    #[error("the text must not contain a NUL character")]
    Nul,
    /// Longer than `max` characters after scrubbing.
    #[error("the text is longer than {max} characters")]
    TooLong {
        /// The cap that was exceeded.
        max: usize,
    },
    /// The scrubber refused the text. Carries the pointer and the rule, never the text
    /// ([`Unmasked`]).
    #[error("not saved: the text looks like it holds a credential ({})", .0.rule)]
    Unmasked(Unmasked),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ids::WorkspaceId;
    use crate::scrub::MinimalScrubber;

    fn plain() -> MinimalScrubber {
        MinimalScrubber::new(Vec::<String>::new())
    }

    fn project_row(slug: &str, owner_workspace_id: Option<WorkspaceId>) -> Project {
        let now = DateTime::from_timestamp(1_800_000_000, 0).expect("a valid instant");
        Project {
            id: ProjectId::new(),
            slug: slug.to_owned(),
            name: slug.to_owned(),
            description: String::new(),
            project_type: "software".to_owned(),
            owner_workspace_id,
            secret_provider: None,
            secret_scope: None,
            settings: Value::Null,
            target_id: None,
            created_by: UserId::new(),
            created_at: now,
            updated_at: now,
        }
    }

    /// MOD-167 M1 S4: an entry is `workspace`-scoped exactly when its project row is a workspace's
    /// scope row.
    #[test]
    fn memory_scope_is_workspace_exactly_on_a_scope_row() {
        let plain_project = project_row("htui", None);
        let scope_row = project_row("@platform", Some(WorkspaceId::new()));
        assert_eq!(MemoryScope::of(&plain_project), MemoryScope::Project);
        assert_eq!(MemoryScope::of(&scope_row), MemoryScope::Workspace);
        assert_eq!(MemoryScope::Project.as_str(), "project");
        assert_eq!(MemoryScope::Workspace.as_str(), "workspace");
    }

    #[test]
    fn a_blank_text_is_empty() {
        for raw in ["", "   \n\t"] {
            assert_eq!(
                MemorySubject::new(raw, &plain()),
                Err(MemoryTextError::Empty)
            );
            assert_eq!(MemoryBody::new(raw, &plain()), Err(MemoryTextError::Empty));
        }
    }

    #[test]
    fn the_text_is_trimmed() {
        let text = MemorySubject::new("  Build cache \n", &plain()).expect("a subject");
        assert_eq!(text.as_str(), "Build cache");
        assert_eq!(text.into_string(), "Build cache");
    }

    #[test]
    fn one_character_over_the_cap_is_too_long() {
        let at = "a".repeat(MEMORY_SUBJECT_MAX);
        assert_eq!(
            MemorySubject::new(&at, &plain())
                .expect("at the cap")
                .as_str(),
            at
        );
        assert_eq!(
            MemorySubject::new(&"a".repeat(121), &plain()),
            Err(MemoryTextError::TooLong { max: 120 })
        );
        let at = "a".repeat(MEMORY_BODY_MAX);
        assert_eq!(
            MemoryBody::new(&at, &plain()).expect("at the cap").as_str(),
            at
        );
        assert_eq!(
            MemoryBody::new(&"a".repeat(2001), &plain()),
            Err(MemoryTextError::TooLong { max: 2000 })
        );
    }

    #[test]
    fn the_cap_counts_characters_not_bytes() {
        let at = "é".repeat(120);
        assert_eq!(at.len(), 240);
        assert!(MemorySubject::new(&at, &plain()).is_ok());
        assert_eq!(
            MemorySubject::new(&"é".repeat(121), &plain()),
            Err(MemoryTextError::TooLong { max: 120 })
        );
    }

    #[test]
    fn a_known_secret_is_masked() {
        let scrubber = MinimalScrubber::new(["hunter2-secret".to_owned()]);
        let text = MemoryBody::new("pass is hunter2-secret", &scrubber).expect("masked");
        assert_eq!(text.as_str(), "pass is [REDACTED]");
    }

    /// Blueprint P-1: the cap applies to the scrubbed text, so masking that lengthens a subject
    /// past the cap is refused here, not by the DB CHECK.
    #[test]
    fn masking_that_overflows_the_cap_is_too_long() {
        let scrubber = MinimalScrubber::new(["abcdef".to_owned()]);
        let raw = vec!["abcdef"; 17].join(" ");
        assert_eq!(raw.chars().count(), 118);
        assert!(MemorySubject::new(&raw, &plain()).is_ok(), "fits unmasked");
        assert_eq!(
            MemorySubject::new(&raw, &scrubber),
            Err(MemoryTextError::TooLong { max: 120 })
        );
    }

    #[test]
    fn a_credential_shaped_text_is_refused_without_repeating_it() {
        let err = MemoryBody::new("key sk-ant-api03-do-not-print-me", &plain())
            .expect_err("credential-shaped");
        let MemoryTextError::Unmasked(u) = &err else {
            panic!("expected Unmasked, got {err:?}");
        };
        assert_eq!(u.rule, "anthropic_api_key");
        for shown in [err.to_string(), format!("{err:?}")] {
            assert!(!shown.contains("do-not-print-me"), "{shown}");
            assert!(!shown.contains("sk-ant-"), "{shown}");
        }
    }

    /// Postgres `text` cannot hold U+0000 (`22021`); refusing it here keeps `MemStore` and
    /// `PgStore` answering alike (as `SpecError::Nul` and `HandWrittenError::Nul` do).
    #[test]
    fn a_nul_is_refused() {
        for raw in ["build\0cache", "\0", " a\0b "] {
            assert_eq!(
                MemorySubject::new(raw, &plain()),
                Err(MemoryTextError::Nul),
                "subject {raw:?}"
            );
            assert_eq!(
                MemoryBody::new(raw, &plain()),
                Err(MemoryTextError::Nul),
                "body {raw:?}"
            );
        }
        assert_eq!(
            MemoryTextError::Nul.to_string(),
            "the text must not contain a NUL character"
        );
    }

    #[test]
    fn debug_prints_the_length_only() {
        let subject = MemorySubject::new("Build cache", &plain()).expect("a subject");
        assert_eq!(format!("{subject:?}"), "MemorySubject { len: 11 }");
        let body = MemoryBody::new("Clear target/.", &plain()).expect("a body");
        assert_eq!(format!("{body:?}"), "MemoryBody { len: 14 }");
    }

    /// Blueprint P-13: a body-capped text is a [`MemoryBody`], which no subject field accepts, so
    /// a 121..=2000-character subject cannot reach a store (the type split; the `compile_fail`
    /// examples on [`MemorySubject`] pin the other direction).
    #[test]
    fn a_body_length_text_is_not_a_subject() {
        let long = "a".repeat(MEMORY_SUBJECT_MAX + 1);
        assert!(MemoryBody::new(&long, &plain()).is_ok(), "fits a body");
        assert_eq!(
            MemorySubject::new(&long, &plain()),
            Err(MemoryTextError::TooLong {
                max: MEMORY_SUBJECT_MAX
            })
        );
    }

    #[test]
    fn memory_subject_key_folds_like_btrim_lower() {
        assert_eq!(memory_subject_key(" Build Cache "), "build cache");
        assert_eq!(memory_subject_key("\tX"), "\tx", "btrim keeps a tab");
    }

    /// MOD-163 D15: a person's entry is person-written. MOD-164 D2 adds `run`.
    #[test]
    fn memory_source_is_person_and_person_written() {
        assert_eq!(MemorySource::ALL, [MemorySource::Person, MemorySource::Run]);
        assert_eq!(MemorySource::Person.as_str(), "person");
        assert_eq!(MemorySource::Person.trust(), "person-written");
        let json = serde_json::to_value(MemorySource::Person).expect("serialise");
        assert_eq!(json, serde_json::json!("person"));
        let back: MemorySource = serde_json::from_value(json).expect("decode");
        assert_eq!(back, MemorySource::Person);
    }

    /// MOD-167 M1 F1 R1: the prompt's `trust` attribute and a memory hit's `trust` are one rule,
    /// [`MemorySource::trust_label`]: a person-trusted entry says so whoever wrote it, any other
    /// the source's label.
    #[test]
    fn trust_label_is_person_trusted_for_a_trusted_entry_else_the_sources_label() {
        for source in MemorySource::ALL {
            assert_eq!(source.trust_label(false), source.trust());
            assert_eq!(source.trust_label(true), "person-trusted");
        }
    }

    /// MOD-164 D2: a run's capture step writes `source = 'run'`, rendered `model-written`.
    #[test]
    fn memory_source_run_is_model_written() {
        assert_eq!(MemorySource::Run.as_str(), "run");
        assert_eq!(MemorySource::Run.trust(), "model-written");
        let json = serde_json::to_value(MemorySource::Run).expect("serialise");
        assert_eq!(json, serde_json::json!("run"));
        let back: MemorySource = serde_json::from_value(json).expect("decode");
        assert_eq!(back, MemorySource::Run);
        assert_eq!(MEMORY_RUN_WRITE_CAP, 3);
    }

    /// MOD-164 D2: the `evidence` JSONB's shape, one citation per quoted step.
    #[test]
    fn memory_evidence_round_trips() {
        let step = StepId::from_uuid(uuid::Uuid::from_u128(9));
        let evidence = MemoryEvidence {
            citations: vec![MemoryCitation {
                step_id: step,
                quote: "error: linker `cc` not found".to_owned(),
            }],
        };
        let json = serde_json::to_value(&evidence).expect("serialise");
        assert_eq!(
            json,
            serde_json::json!({"citations": [{
                "step_id": step.to_string(),
                "quote": "error: linker `cc` not found",
            }]})
        );
        assert_eq!(
            serde_json::from_value::<MemoryEvidence>(json).expect("decode"),
            evidence
        );
    }

    /// MOD-167 D7: `searchable` is left out of the JSON when false, so a snapshot frozen without
    /// knowledge search keeps the bytes it had before, and one frozen before the field decodes as
    /// false. When true it is written and read back.
    #[test]
    fn snapshot_memory_searchable_is_left_out_when_false_and_defaults_to_false() {
        let mut memory = SnapshotMemory {
            estimator: "chars-v2".to_owned(),
            total: 1,
            entries: Vec::new(),
            searchable: false,
        };
        let json = serde_json::to_value(&memory).expect("serialise");
        assert!(json.get("searchable").is_none(), "{json}");
        assert_eq!(
            serde_json::to_string(&memory).expect("serialise"),
            r#"{"estimator":"chars-v2","total":1,"entries":[]}"#,
            "the pre-MOD-167 bytes"
        );
        let back: SnapshotMemory =
            serde_json::from_value(json).expect("a snapshot without the key");
        assert!(!back.searchable);
        assert_eq!(back, memory);

        memory.searchable = true;
        let json = serde_json::to_value(&memory).expect("serialise");
        assert_eq!(json["searchable"], true, "{json}");
        let back: SnapshotMemory = serde_json::from_value(json).expect("decode");
        assert!(back.searchable);
        assert_eq!(back, memory);
    }

    /// Blueprint P-15: a later builder's snapshot (MOD-164, MOD-166 add fields) still decodes.
    #[test]
    fn snapshot_memory_round_trips_with_unknown_fields_ignored() {
        let memory = SnapshotMemory {
            estimator: "chars-v2".to_owned(),
            total: 2,
            entries: vec![SnapshotMemoryEntry {
                id: MemoryEntryId::from_uuid(uuid::Uuid::from_u128(7)),
                version: 3,
                kind: MemoryKind::Gotcha,
                subject: "Build cache".to_owned(),
                body: "Clear target/.".to_owned(),
                source: MemorySource::Person,
                trusted: false,
            }],
            searchable: false,
        };
        let mut json = serde_json::to_value(&memory).expect("serialise");
        assert_eq!(
            serde_json::from_value::<SnapshotMemory>(json.clone()).expect("decode"),
            memory
        );
        json["pinned"] = serde_json::json!(true);
        json["entries"][0]["suspect_since"] = serde_json::json!("2026-11-08");
        assert_eq!(
            serde_json::from_value::<SnapshotMemory>(json).expect("decode with unknown fields"),
            memory
        );
    }

    /// MOD-166 D2: a pin path is trimmed and loses a leading `./`; what is left is a relative,
    /// forward-slash path of non-empty segments, none of them `..`.
    #[test]
    fn normalise_pin_path_keeps_a_relative_path() {
        for (raw, expected) in [
            ("src/lib.rs", "src/lib.rs"),
            ("  src/lib.rs \n", "src/lib.rs"),
            ("./src/lib.rs", "src/lib.rs"),
            (" ./Cargo.toml", "Cargo.toml"),
            ("a..b/c..", "a..b/c.."),
            (".github/workflows/ci.yml", ".github/workflows/ci.yml"),
            ("dir/é.rs", "dir/é.rs"),
        ] {
            assert_eq!(
                normalise_pin_path(raw).as_deref(),
                Some(expected),
                "{raw:?}"
            );
        }
        let at_cap = "a".repeat(MEMORY_PIN_PATH_MAX_BYTES);
        assert_eq!(normalise_pin_path(&at_cap), Some(at_cap.clone()));
    }

    /// MOD-166 D2: an empty or absolute path, a backslash, a `.`, `..` or empty segment, a NUL
    /// and more than 512 bytes are refused.
    #[test]
    fn normalise_pin_path_refuses_what_is_not_a_repo_path() {
        for raw in [
            "",
            "   ",
            "./",
            "/etc/passwd",
            " /src/lib.rs",
            "src\\lib.rs",
            "..",
            "../outside",
            "src/../../outside",
            "src/..",
            "src//lib.rs",
            "src/",
            "a\0b",
            ".",
            "./.",
            "src/./lib.rs",
            "src/.",
            "./src/./lib.rs",
        ] {
            assert_eq!(normalise_pin_path(raw), None, "{raw:?}");
        }
        assert_eq!(MEMORY_PIN_PATH_MAX_BYTES, 512);
        assert_eq!(
            normalise_pin_path(&"a".repeat(MEMORY_PIN_PATH_MAX_BYTES + 1)),
            None
        );
        assert_eq!(
            normalise_pin_path(&format!("./{}", "é".repeat(256))).map(|p| p.len()),
            Some(512),
            "the cap counts the normalised path's bytes"
        );
        assert_eq!(normalise_pin_path(&"é".repeat(257)), None);
    }

    /// MOD-166 D2: the caps, the reasons' text, and the stamp's JSONB shape.
    #[test]
    fn freshness_caps_reasons_and_stamp_shape() {
        assert_eq!((MEMORY_PIN_PATHS_MAX, MEMORY_STAMPS_MAX), (5, 5));
        assert_eq!(
            SuspectReason::ALL
                .iter()
                .map(|r| r.as_str())
                .collect::<Vec<_>>(),
            ["pin", "requirement", "usage"]
        );
        let stamp = RequirementStamp {
            requirement_id: RequirementId::from_uuid(uuid::Uuid::from_u128(4)),
            key: "R-MEM-3".to_owned(),
            version: 2,
        };
        let json = serde_json::to_value(&stamp).expect("serialise");
        assert_eq!(
            json,
            serde_json::json!({
                "requirement_id": stamp.requirement_id.to_string(),
                "key": "R-MEM-3",
                "version": 2,
            })
        );
        assert_eq!(
            serde_json::from_value::<RequirementStamp>(json).expect("decode"),
            stamp
        );
        assert_eq!(
            MemoryFreshness::default(),
            MemoryFreshness {
                trusted: false,
                person_touched: false,
                suspect: None,
                suspect_note: None,
                pin: None,
                stamps: Vec::new(),
                baseline: MemoryBaseline {
                    shown: 0,
                    failed: 0
                },
            }
        );
    }

    /// MOD-166 M2 D4: a freshness serialised before the note column decodes with no note.
    #[test]
    fn a_freshness_without_a_suspect_note_decodes_with_none() {
        let mut json = serde_json::to_value(MemoryFreshness {
            suspect_note: Some("kept".to_owned()),
            ..MemoryFreshness::default()
        })
        .expect("serialise");
        assert_eq!(json["suspect_note"], "kept");
        json.as_object_mut()
            .expect("an object")
            .remove("suspect_note")
            .expect("serialised");
        assert_eq!(
            serde_json::from_value::<MemoryFreshness>(json).expect("decode"),
            MemoryFreshness::default()
        );
    }

    /// MOD-166 M2 D4: the note is trimmed, scrubbed, and capped at 300 characters after
    /// scrubbing.
    #[test]
    fn a_suspect_note_is_checked_like_the_other_texts() {
        assert_eq!(MEMORY_SUSPECT_NOTE_MAX, 300);
        let note = SuspectNote::new("  The path moved.\n", &plain()).expect("a note");
        assert_eq!(note.as_str(), "The path moved.");
        assert_eq!(format!("{note:?}"), "SuspectNote { len: 15 }");
        assert_eq!(note.into_string(), "The path moved.");
        let at = "é".repeat(MEMORY_SUSPECT_NOTE_MAX);
        assert!(SuspectNote::new(&at, &plain()).is_ok());
        assert_eq!(
            SuspectNote::new(&"é".repeat(301), &plain()),
            Err(MemoryTextError::TooLong { max: 300 })
        );
        assert_eq!(
            SuspectNote::new("  ", &plain()),
            Err(MemoryTextError::Empty)
        );
        assert_eq!(
            SuspectNote::new("a\0b", &plain()),
            Err(MemoryTextError::Nul)
        );
        let masked = MinimalScrubber::new(["hunter2-secret".to_owned()]);
        assert_eq!(
            SuspectNote::new("pass hunter2-secret", &masked)
                .expect("masked")
                .as_str(),
            "pass [REDACTED]"
        );
        let refused = SuspectNote::new("key sk-ant-api03-do-not-print-me", &plain())
            .expect_err("credential-shaped");
        assert!(matches!(refused, MemoryTextError::Unmasked(_)));
        assert!(!format!("{refused:?}").contains("do-not-print-me"));
    }

    /// MOD-166 M2 D4: the three answers the store takes from a re-validation turn.
    #[test]
    fn a_revalidation_is_one_of_three_answers() {
        let note = SuspectNote::new("the file still exists", &plain()).expect("a note");
        let answers = [
            MemoryRevalidation::Reconfirm {
                pin_commit: Some("abc".to_owned()),
            },
            MemoryRevalidation::Retire,
            MemoryRevalidation::Decline { note },
        ];
        assert_eq!(answers.len(), 3);
        assert_ne!(answers[0], answers[1]);
        assert_eq!(
            answers[0].clone(),
            MemoryRevalidation::Reconfirm {
                pin_commit: Some("abc".to_owned())
            }
        );
    }

    /// MOD-166 D2: a `MemoryEntry` serialised before MOD-166 (no `freshness`) still decodes, with
    /// an empty freshness.
    #[test]
    fn a_memory_entry_without_freshness_decodes_empty() {
        let at = DateTime::from_timestamp(1_793_491_200, 0).expect("in range");
        let entry = MemoryEntry {
            id: MemoryEntryId::from_uuid(uuid::Uuid::from_u128(1)),
            project_id: ProjectId::from_uuid(uuid::Uuid::from_u128(2)),
            kind: MemoryKind::Fact,
            subject: "Build cache".to_owned(),
            body: "Clear target/.".to_owned(),
            state: MemoryState::Active,
            version: 1,
            confirmed_at: at,
            superseded_by: None,
            created_by: UserId::from_uuid(uuid::Uuid::from_u128(3)),
            created_at: at,
            updated_at: at,
            source: MemorySource::Person,
            provenance: None,
            evidence: None,
            usage: MemoryUsage::default(),
            freshness: MemoryFreshness::default(),
        };
        let mut json = serde_json::to_value(&entry).expect("serialise");
        json.as_object_mut()
            .expect("an object")
            .remove("freshness")
            .expect("freshness serialised");
        assert_eq!(
            serde_json::from_value::<MemoryEntry>(json).expect("decode"),
            entry
        );
    }

    /// A person's active entry with every column at a plain value, for the freeze tests.
    fn plain_entry() -> MemoryEntry {
        let at = DateTime::from_timestamp(1_793_491_200, 0).expect("in range");
        MemoryEntry {
            id: MemoryEntryId::from_uuid(uuid::Uuid::from_u128(1)),
            project_id: ProjectId::from_uuid(uuid::Uuid::from_u128(2)),
            kind: MemoryKind::Fact,
            subject: "Build cache".to_owned(),
            body: "Clear target/.".to_owned(),
            state: MemoryState::Active,
            version: 4,
            confirmed_at: at,
            superseded_by: None,
            created_by: UserId::from_uuid(uuid::Uuid::from_u128(3)),
            created_at: at,
            updated_at: at,
            source: MemorySource::Run,
            provenance: None,
            evidence: None,
            usage: MemoryUsage::default(),
            freshness: MemoryFreshness::default(),
        }
    }

    /// MOD-166 M3 D1: `freeze` copies the entry's trust mark, and the source stays the writer's.
    #[test]
    fn freeze_carries_the_trust_mark() {
        let mut entry = plain_entry();
        let frozen = SnapshotMemoryEntry::freeze(&entry, MemorySource::Run);
        assert!(!frozen.trusted, "an untrusted entry freezes untrusted");
        entry.freshness.trusted = true;
        let frozen = SnapshotMemoryEntry::freeze(&entry, MemorySource::Run);
        assert_eq!(
            (frozen.trusted, frozen.source, frozen.version),
            (true, MemorySource::Run, 4),
            "a trusted entry freezes trusted, its source and version as they were"
        );
    }

    /// MOD-166 M3 D1, A6: an untrusted entry serialises to the bytes it had before M3 (no
    /// `trusted` key), a snapshot frozen before M3 decodes untrusted, and a trusted one round-trips.
    #[test]
    fn snapshot_trusted_is_omitted_when_false_and_defaults_on_decode() {
        let untrusted = SnapshotMemoryEntry::freeze(&plain_entry(), MemorySource::Person);
        let json = serde_json::to_value(&untrusted).expect("serialise");
        assert_eq!(
            json,
            serde_json::json!({
                "id": untrusted.id.to_string(),
                "version": 4,
                "kind": "fact",
                "subject": "Build cache",
                "body": "Clear target/.",
                "source": "person",
            }),
            "no `trusted` key: the pre-M3 bytes"
        );
        assert_eq!(
            serde_json::from_value::<SnapshotMemoryEntry>(json).expect("decode an old snapshot"),
            untrusted,
            "an old snapshot decodes untrusted"
        );
        let trusted = SnapshotMemoryEntry {
            trusted: true,
            ..untrusted
        };
        let json = serde_json::to_value(&trusted).expect("serialise");
        assert_eq!(json["trusted"], serde_json::json!(true));
        assert_eq!(
            serde_json::from_value::<SnapshotMemoryEntry>(json).expect("decode"),
            trusted
        );
    }

    /// MOD-166 M3 D2: the showings' bounds.
    #[test]
    fn showings_bounds() {
        assert_eq!((MEMORY_SHOWINGS_MAX, MEMORY_SHOWINGS_SCAN_RUNS), (10, 200));
    }

    #[test]
    fn only_active_and_suspect_are_live() {
        let live: Vec<bool> = MemoryState::ALL.iter().map(|s| s.is_live()).collect();
        assert_eq!(live, [true, true, false, false]);
    }
}
