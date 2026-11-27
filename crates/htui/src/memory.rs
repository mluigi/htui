//! MOD-163 M3 D21: the Hierarchy memory pane's store requests, the [`crate::requirements`] shape.
//!
//! One read per event and never one per keystroke. Every write re-reads the project's entries
//! rather than handing the pane the row its outcome carries: a write that landed answers
//! [`StoreReply::MemoryWritten`], carrying the re-read (or, when only the re-read failed, its
//! failure: the write has landed). An amend, retire or supersede that missed its version answers
//! [`StoreReply::MemoryStale`] with the row as it is now. Offline every write is refused before
//! anything is sent, and the read answers `entries: None` (the table is not mirrored, M1 D7).
//!
//! **The subject clash is typed, not parsed** (D21). A create or an amend the store refuses with a
//! [`StoreError::Constraint`] is followed by a re-read of the project's live entries; the one whose
//! folded subject ([`memory_subject_key`]) matches, other than the entry being amended (blueprint
//! P-7a), is answered as [`StoreReply::MemorySubjectTaken`]. A refusal with no such holder stays the
//! store's error, which [`crate::store_worker::serve`] answers as `Failed`.
//!
//! The worker fills the author and the box from [`Backend::this_user`] and [`Backend::box_info`]:
//! the render side never holds a `UserId` (`R-NF-3`). Nothing here reads the clock.
//!
//! **MOD-166 M3 D5, D6: the detail, the person's verbs, and where a pin's commit comes from.**
//! [`StoreRequest::MemoryDetail`] reads an entry's revisions, the runs that showed it, the
//! project's repo names, the provenance item's key and (MOD-167 M2) its nearest entries, the
//! indexer's near-duplicate candidates for a person to judge; it reads unmirrored rows, so offline
//! it is refused before anything is sent, as a write is. A re-confirm, a trust mark and a person's
//! pin and keys answer as the other writes do. A pin's commit is read here, never typed: the head
//! of the repo's default branch in this box's checkout of it (`repo_box_path`), through
//! `htui_orch::isolate::git`'s `gix` reads, run off the runtime. A re-confirm moves a pin to that
//! head only when the head still holds every pinned path ([`PinMove`]); a person's pin goes to the
//! repo whose head holds the most of the paths (a tie: the primary, then id order, the capture's
//! rule) and is refused, naming the missing paths, unless that repo holds all of them. A person's
//! save whose paths are the pin's own, in any order, keeps the pin and reads no repo.

use std::path::PathBuf;

use htui_core::model::{
    BoxId, MemoryEntry, MemoryEntryId, MemoryFacts, MemoryNeighbour, MemoryPatch, MemoryPin,
    MemoryPinChange, MemoryReconfirm, MemoryRevision, MemoryShowing, MemoryState, MemorySupersede,
    MemoryUpdate, NewMemoryEntry, NewMemoryPin, ProjectId, Repo, RepoId, memory_subject_key,
    normalise_pin_path,
};
use htui_core::store::{
    MemoryNeighbourStore as _, ReadStore as _, Result, StoreError, WriteStore as _,
};
use htui_orch::isolate::git;
use htui_store::{Backend, DATABASE_UNREACHABLE, Writer};

use crate::store_worker::{StoreReply, StoreRequest};

/// The nine request names, in [`StoreRequest`] order.
///
/// The pane's `Failed` matches read from here. [`StoreRequest::name`]'s arms spell the same nine
/// as literals, and the `request_names_match_the_name_arms` test pins them to this list.
pub const REQUEST_NAMES: [&str; 9] = [
    "memory_entries",
    "create_memory_entry",
    "amend_memory_entry",
    "retire_memory_entry",
    "supersede_memory_entry",
    "memory_detail",
    "reconfirm_memory_entry",
    "set_memory_trusted",
    "set_memory_facts",
];

/// The pane's read: a refused read leaves the pane with no list.
pub const READ_NAME: &str = REQUEST_NAMES[0];

/// MOD-166 M3 D6: the detail view's read. A refusal leaves the open view saying so (A9).
pub const DETAIL_NAME: &str = REQUEST_NAMES[5];

/// The seven memory writes (A3): every request but the list and the detail.
pub const WRITE_NAMES: [&str; 7] = [
    REQUEST_NAMES[1],
    REQUEST_NAMES[2],
    REQUEST_NAMES[3],
    REQUEST_NAMES[4],
    REQUEST_NAMES[6],
    REQUEST_NAMES[7],
    REQUEST_NAMES[8],
];

/// Whether `name` is one of the seven memory writes ([`WRITE_NAMES`]).
#[must_use]
pub fn is_write(name: &str) -> bool {
    WRITE_NAMES.contains(&name)
}

/// D5: a re-confirmed pin stays because its repo was deleted (A10).
pub const PIN_REPO_GONE: &str = "the pin's repo is gone";

/// D5: a re-confirmed pin stays because this box has no checkout of its repo.
pub const PIN_NOT_CHECKED_OUT: &str = "the pin's repo is not checked out on this box";

/// D5: a re-confirmed pin stays because its repo's default branch has no head in this box's
/// checkout.
pub const PIN_NO_HEAD: &str = "the pin's branch has no head on this box";

/// D5: a re-confirmed pin stays because this box's checkout of its repo could not be read.
pub const PIN_UNREADABLE: &str = "the pin's repo could not be read on this box";

/// D5: a re-confirmed pin stays because the head no longer holds every pinned path.
pub const PIN_PATH_GONE: &str = "a pinned path is not at the head";

/// D5: a person's pin in a project without a repo.
pub const PINS_NEED_A_REPO: &str = "pins need a git repo; this project has none";

/// D5: a person's pin where no repo of the project is checked out on this box.
pub const NO_CHECKOUT_HERE: &str = "no repo of this project is checked out on this box";

/// D5: a person's pin whose chosen repo's head lacks `missing`; nothing was written. `unread`
/// names the repos checked out here that could not be read or have no head: they might hold the
/// missing paths.
#[must_use]
pub fn not_at_head(repo: &str, branch: &str, missing: &[String], unread: &[String]) -> String {
    let missing = missing.join(", ");
    if unread.is_empty() {
        format!("not at {repo} {branch} head: {missing}; nothing was written")
    } else {
        format!(
            "not at {repo} {branch} head: {missing}; {} could not be read here and might hold \
             them; nothing was written",
            unread.join(", ")
        )
    }
}

/// D5: a person's pin where the only checkouts here have no head on their default branch.
#[must_use]
pub fn no_head_here(repo: &str, branch: &str) -> String {
    format!("{repo} has no {branch} head on this box; nothing was written")
}

/// D5: a person's pin where the only checkouts here could not be read.
#[must_use]
pub fn unreadable_here(repo: &str, error: &str) -> String {
    format!("cannot read {repo} on this box: {error}; nothing was written")
}

/// What a re-confirm did with the entry's pin (MOD-166 M3 D5). `Copy`, so [`MemoryWrite`] stays
/// `Copy` (A2): the reason is a fixed sentence, and the new commit is the re-read entry's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinMove {
    /// The pin's commit moved to its repo's head on this box, which holds every pinned path.
    Moved,
    /// The pin's commit already was its repo's head on this box, which holds every pinned path:
    /// nothing moved.
    Unchanged,
    /// The re-confirm landed and the pin stayed where it was, so the sweep may flag the entry
    /// again.
    Kept {
        /// Why: one of `PIN_REPO_GONE`, `PIN_NOT_CHECKED_OUT`, `PIN_NO_HEAD`, `PIN_UNREADABLE`
        /// or `PIN_PATH_GONE`.
        why: &'static str,
    },
    /// The entry has no pin.
    Unpinned,
}

/// What [`StoreRequest::MemoryDetail`] answers beside the entry the pane already lists (MOD-166
/// M3 D6).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MemoryDetail {
    /// The entry's revisions in `version` order, oldest first, as the store answers them.
    pub revisions: Vec<MemoryRevision>,
    /// The recent runs whose prompts showed the entry, newest first (D2's window).
    pub showings: Vec<MemoryShowing>,
    /// The project's repos by name order, for the pin line.
    pub repos: Vec<(RepoId, String)>,
    /// The key of the entry's provenance item; `None` for a person's entry, or once the item is
    /// gone.
    pub item_key: Option<String>,
    /// The current version's nearest entries across collections, candidates for a person to
    /// judge; `None` before any check.
    pub neighbours: Option<Vec<MemoryNeighbour>>,
}

/// What a landed memory write did, carried by [`StoreReply::MemoryWritten`] beside the re-read
/// (the self-naming outcome, [`crate::requirements::RequirementWrite`]'s shape). Ids and versions
/// only: the text stays in the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryWrite {
    /// [`StoreRequest::CreateMemoryEntry`]: the entry landed at version 1.
    Created {
        /// The id the worker minted.
        id: MemoryEntryId,
    },
    /// [`StoreRequest::AmendMemoryEntry`] at the head.
    Amended {
        /// The entry.
        id: MemoryEntryId,
        /// The version written.
        version: i32,
    },
    /// [`StoreRequest::RetireMemoryEntry`] at the head.
    Retired {
        /// The entry.
        id: MemoryEntryId,
    },
    /// [`StoreRequest::SupersedeMemoryEntry`]: `old` is superseded by `new`.
    Superseded {
        /// The entry replaced.
        old: MemoryEntryId,
        /// The entry that replaced it.
        new: MemoryEntryId,
    },
    /// [`StoreRequest::ReconfirmMemoryEntry`] at the head (MOD-166 M3 D5).
    Reconfirmed {
        /// The entry.
        id: MemoryEntryId,
        /// What happened to its pin.
        pin: PinMove,
    },
    /// [`StoreRequest::SetMemoryTrusted`] at the head.
    Trusted {
        /// The entry.
        id: MemoryEntryId,
        /// The mark written.
        trusted: bool,
    },
    /// [`StoreRequest::SetMemoryFacts`] at the head: the pin and the stamps replaced.
    FactsSet {
        /// The entry.
        id: MemoryEntryId,
    },
}

impl MemoryWrite {
    /// The [`StoreRequest::name`] of the write this answers.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Created { .. } => REQUEST_NAMES[1],
            Self::Amended { .. } => REQUEST_NAMES[2],
            Self::Retired { .. } => REQUEST_NAMES[3],
            Self::Superseded { .. } => REQUEST_NAMES[4],
            Self::Reconfirmed { .. } => REQUEST_NAMES[6],
            Self::Trusted { .. } => REQUEST_NAMES[7],
            Self::FactsSet { .. } => REQUEST_NAMES[8],
        }
    }

    /// The entry the pane puts its cursor on after the write: the new one of a supersede.
    #[must_use]
    pub const fn entry(self) -> MemoryEntryId {
        match self {
            Self::Created { id }
            | Self::Amended { id, .. }
            | Self::Retired { id }
            | Self::Reconfirmed { id, .. }
            | Self::Trusted { id, .. }
            | Self::FactsSet { id } => id,
            Self::Superseded { new, .. } => new,
        }
    }
}

/// The states the pane lists (D20): the live ones (`active | suspect`) unless `all`, which reads
/// every state.
#[must_use]
pub fn states(all: bool) -> Option<Vec<MemoryState>> {
    (!all).then(|| vec![MemoryState::Active, MemoryState::Suspect])
}

/// Serves one memory request, off the UI task.
///
/// # Errors
/// [`StoreError::Unreachable`] with `DATABASE_UNREACHABLE` for a write offline, before anything
/// is sent, and for the detail too; the store's own refusal otherwise (a subject clash with a live
/// holder is answered as [`StoreReply::MemorySubjectTaken`] instead); a person's pin D5 refuses as
/// a [`StoreError::Constraint`] sentence; [`StoreError::Backend`] for a request that is not one of
/// this module's nine.
pub async fn serve(backend: &Backend, request: &StoreRequest) -> Result<StoreReply> {
    match request {
        StoreRequest::MemoryEntries { project, all } => Ok(StoreReply::Memory {
            project: *project,
            entries: backend.memory_entries(*project, states(*all)).await?,
        }),
        StoreRequest::CreateMemoryEntry {
            project,
            all,
            kind,
            subject,
            body,
        } => {
            let writer = write_access(backend)?;
            let me = backend.this_user().await?;
            let box_id = backend.box_info().await?.map(|row| row.box_id);
            let new = NewMemoryEntry {
                id: MemoryEntryId::new(),
                kind: *kind,
                subject: subject.clone(),
                body: body.clone(),
                created_by: me,
                box_id,
            };
            match writer.create_memory_entry(*project, new).await {
                Ok(row) => {
                    Ok(written(backend, *project, *all, MemoryWrite::Created { id: row.id }).await)
                }
                Err(StoreError::Constraint(refusal)) => {
                    clash(backend, *project, subject.as_str(), None, refusal).await
                }
                Err(other) => Err(other),
            }
        }
        StoreRequest::AmendMemoryEntry {
            project,
            all,
            id,
            expected,
            kind,
            subject,
            body,
        } => {
            let writer = write_access(backend)?;
            let me = backend.this_user().await?;
            let box_id = backend.box_info().await?.map(|row| row.box_id);
            let patch = MemoryPatch {
                kind: Some(*kind),
                subject: Some(subject.clone()),
                body: Some(body.clone()),
                author_id: me,
                box_id,
            };
            match writer.amend_memory_entry(*id, *expected, patch).await {
                Ok(MemoryUpdate::Updated(row)) => {
                    let landed = MemoryWrite::Amended {
                        id: row.id,
                        version: row.version,
                    };
                    Ok(written(backend, *project, *all, landed).await)
                }
                Ok(MemoryUpdate::Diverged { head, .. }) => {
                    stale(backend, *project, *all, head).await
                }
                // P-7a: the amended entry holds its own folded subject, so it is never the holder.
                Err(StoreError::Constraint(refusal)) => {
                    clash(backend, *project, subject.as_str(), Some(*id), refusal).await
                }
                Err(other) => Err(other),
            }
        }
        StoreRequest::RetireMemoryEntry {
            project,
            all,
            id,
            expected,
        } => {
            let writer = write_access(backend)?;
            let me = backend.this_user().await?;
            let box_id = backend.box_info().await?.map(|row| row.box_id);
            match writer
                .retire_memory_entry(*id, *expected, me, box_id)
                .await?
            {
                MemoryUpdate::Updated(row) => {
                    Ok(written(backend, *project, *all, MemoryWrite::Retired { id: row.id }).await)
                }
                MemoryUpdate::Diverged { head, .. } => stale(backend, *project, *all, head).await,
            }
        }
        StoreRequest::SupersedeMemoryEntry {
            project,
            all,
            old,
            expected,
            kind,
            subject,
            body,
        } => {
            let writer = write_access(backend)?;
            let me = backend.this_user().await?;
            let box_id = backend.box_info().await?.map(|row| row.box_id);
            let new = NewMemoryEntry {
                id: MemoryEntryId::new(),
                kind: *kind,
                subject: subject.clone(),
                body: body.clone(),
                created_by: me,
                box_id,
            };
            // D21 types the clash of a create or an amend only: a supersede's refusal stays the
            // store's, answered as `Failed`.
            match writer.supersede_memory_entry(*old, *expected, new).await? {
                MemorySupersede::Superseded { new, .. } => {
                    let landed = MemoryWrite::Superseded {
                        old: *old,
                        new: new.id,
                    };
                    Ok(written(backend, *project, *all, landed).await)
                }
                MemorySupersede::Diverged { head, .. } => {
                    stale(backend, *project, *all, head).await
                }
            }
        }
        StoreRequest::MemoryDetail { project, id } => {
            let writer = write_access(backend)?;
            let detail = MemoryDetail {
                revisions: backend.memory_revisions(*id).await?.unwrap_or_default(),
                showings: writer.memory_showings(*id).await?,
                repos: writer
                    .repos(*project)
                    .await?
                    .into_iter()
                    .map(|repo| (repo.id, repo.name))
                    .collect(),
                item_key: item_key(backend, *project, *id).await?,
                neighbours: backend.memory_neighbours(*id).await?,
            };
            Ok(StoreReply::MemoryDetail {
                project: *project,
                id: *id,
                detail: Box::new(detail),
            })
        }
        StoreRequest::ReconfirmMemoryEntry {
            project,
            all,
            id,
            expected,
        } => {
            let writer = write_access(backend)?;
            let me = backend.this_user().await?;
            let here = backend.box_info().await?.map(|row| row.box_id);
            let pin = entry(backend, *project, *id)
                .await?
                .and_then(|row| row.freshness.pin);
            let (moved, pin_commit) = match pin {
                Some(pin) => pin_move(&writer, *project, here, &pin).await?,
                None => (PinMove::Unpinned, None),
            };
            let reconfirm = MemoryReconfirm {
                pin_commit,
                author_id: me,
                box_id: here,
            };
            match writer
                .reconfirm_memory_entry(*id, *expected, reconfirm)
                .await?
            {
                MemoryUpdate::Updated(row) => {
                    let landed = MemoryWrite::Reconfirmed {
                        id: row.id,
                        pin: moved,
                    };
                    Ok(written(backend, *project, *all, landed).await)
                }
                MemoryUpdate::Diverged { head, .. } => stale(backend, *project, *all, head).await,
            }
        }
        StoreRequest::SetMemoryTrusted {
            project,
            all,
            id,
            expected,
            trusted,
        } => {
            let writer = write_access(backend)?;
            let me = backend.this_user().await?;
            let box_id = backend.box_info().await?.map(|row| row.box_id);
            match writer
                .set_memory_trusted(*id, *expected, *trusted, me, box_id)
                .await?
            {
                MemoryUpdate::Updated(row) => {
                    let landed = MemoryWrite::Trusted {
                        id: row.id,
                        trusted: *trusted,
                    };
                    Ok(written(backend, *project, *all, landed).await)
                }
                MemoryUpdate::Diverged { head, .. } => stale(backend, *project, *all, head).await,
            }
        }
        StoreRequest::SetMemoryFacts {
            project,
            all,
            id,
            expected,
            paths,
            keys,
        } => {
            let writer = write_access(backend)?;
            let me = backend.this_user().await?;
            let here = backend.box_info().await?.map(|row| row.box_id);
            let paths = pin_paths(paths);
            // Review M2: the pin's own paths, in any order, keep it where it is (a key-only edit
            // moves no pin and reads no repo); a stale `expected` is refused by the write.
            let held = entry(backend, *project, *id)
                .await?
                .and_then(|row| row.freshness.pin);
            let pin = if paths.is_empty() {
                MemoryPinChange::Clear
            } else if held.is_some_and(|pin| same_paths(&pin.paths, &paths)) {
                MemoryPinChange::Keep
            } else {
                MemoryPinChange::Set(person_pin(&writer, *project, here, paths).await?)
            };
            let facts = MemoryFacts {
                pin,
                requirement_keys: keys.clone(),
            };
            match writer
                .set_memory_facts(*id, *expected, facts, me, here)
                .await?
            {
                MemoryUpdate::Updated(row) => {
                    let landed = MemoryWrite::FactsSet { id: row.id };
                    Ok(written(backend, *project, *all, landed).await)
                }
                MemoryUpdate::Diverged { head, .. } => stale(backend, *project, *all, head).await,
            }
        }
        // `try_serve` routes exactly this module's nine variants here, so the last arm is
        // unreachable from the shell; a caller that reached it anyway is told which request it
        // sent.
        other => Err(StoreError::Backend(format!(
            "not a memory request: {}",
            other.name()
        ))),
    }
}

/// The entry `id` of `project` in any state, or `None` when the project holds no such entry.
async fn entry(
    backend: &Backend,
    project: ProjectId,
    id: MemoryEntryId,
) -> Result<Option<MemoryEntry>> {
    Ok(backend
        .memory_entries(project, None)
        .await?
        .unwrap_or_default()
        .into_iter()
        .find(|row| row.id == id))
}

/// D6: the key of entry `id`'s provenance item; `None` for a person's entry, an unknown entry, or
/// an item since deleted.
async fn item_key(
    backend: &Backend,
    project: ProjectId,
    id: MemoryEntryId,
) -> Result<Option<String>> {
    let item = entry(backend, project, id)
        .await?
        .and_then(|row| row.provenance)
        .and_then(|provenance| provenance.item_id);
    match item {
        Some(item) => Ok(backend.item(item).await?.map(|row| row.key)),
        None => Ok(None),
    }
}

/// This box's checkout of `repo`, from its `repo_box_path` row; `None` without a box or a row.
async fn checkout(writer: &Writer, repo: RepoId, here: Option<BoxId>) -> Result<Option<PathBuf>> {
    let Some(here) = here else {
        return Ok(None);
    };
    Ok(writer
        .repo_box_paths(repo)
        .await?
        .into_iter()
        .find(|row| row.box_id == here)
        .map(|row| PathBuf::from(row.local_path)))
}

/// A checkout's head, and those of the asked paths it holds, in the order asked.
struct Head {
    /// The default branch's commit.
    commit: String,
    /// The paths that commit's tree holds.
    held: Vec<String>,
}

/// D5: the head of `branch` in the checkout at `path` and those of `paths` it holds, or `None`
/// when the branch does not exist there. Both are `gix` reads, so they run off the runtime.
///
/// # Errors
/// The read's failure as a sentence.
async fn head_holding(
    path: PathBuf,
    branch: String,
    paths: Vec<String>,
) -> std::result::Result<Option<Head>, String> {
    tokio::task::spawn_blocking(move || {
        let Some(commit) = git::branch_target(&path, &branch).map_err(|err| err.to_string())?
        else {
            return Ok(None);
        };
        let held = git::paths_at(&path, &commit, &paths).map_err(|err| err.to_string())?;
        Ok(Some(Head { commit, held }))
    })
    .await
    .map_err(|err| format!("the git read did not finish: {err}"))?
}

/// D5: where a re-confirm puts the entry's `pin`. It moves to its repo's head on this box when
/// that head holds every pinned path; otherwise it stays, and the outcome says why.
async fn pin_move(
    writer: &Writer,
    project: ProjectId,
    here: Option<BoxId>,
    pin: &MemoryPin,
) -> Result<(PinMove, Option<String>)> {
    let kept = |why| Ok((PinMove::Kept { why }, None));
    let Some(repo_id) = pin.repo_id else {
        return kept(PIN_REPO_GONE);
    };
    let Some(repo) = writer
        .repos(project)
        .await?
        .into_iter()
        .find(|repo| repo.id == repo_id)
    else {
        return kept(PIN_REPO_GONE);
    };
    // MOD-145: a folder has no branch, so it has no head to hold the pin.
    let Some(branch) = repo.default_branch else {
        return kept(PIN_NO_HEAD);
    };
    let Some(path) = checkout(writer, repo.id, here).await? else {
        return kept(PIN_NOT_CHECKED_OUT);
    };
    match head_holding(path, branch, pin.paths.clone()).await {
        // Review L7: a pin already at the head is not "moved" to the same commit.
        Ok(Some(head)) if head.held.len() == pin.paths.len() && head.commit == pin.commit => {
            Ok((PinMove::Unchanged, None))
        }
        Ok(Some(head)) if head.held.len() == pin.paths.len() => {
            Ok((PinMove::Moved, Some(head.commit)))
        }
        Ok(Some(_)) => kept(PIN_PATH_GONE),
        Ok(None) => kept(PIN_NO_HEAD),
        Err(err) => {
            tracing::warn!(repo = %repo.id, %err, "a re-confirm could not read its pin's repo");
            kept(PIN_UNREADABLE)
        }
    }
}

/// D5: `raw` paths normalised, in the order given, without repeats. A path that does not
/// normalise is passed on as typed: the store refuses it.
fn pin_paths(raw: &[String]) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for raw in raw {
        let path = normalise_pin_path(raw).unwrap_or_else(|| raw.clone());
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

/// Whether `a` and `b` hold the same paths, in any order (neither holds a repeat).
fn same_paths(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().all(|path| b.contains(path))
}

/// D5: a person's pin over `paths` (normalised, at least one). Every project repo with a
/// checkout here is read; the pin goes to the repo whose head holds the most of the paths (a tie:
/// the primary, then id order, the capture's `pin_of` rule), and is refused unless that repo
/// holds every one.
///
/// # Errors
/// [`StoreError::Constraint`] with [`PINS_NEED_A_REPO`], [`NO_CHECKOUT_HERE`],
/// [`not_at_head`], [`no_head_here`] or [`unreadable_here`]: nothing is written.
async fn person_pin(
    writer: &Writer,
    project: ProjectId,
    here: Option<BoxId>,
    paths: Vec<String>,
) -> Result<NewMemoryPin> {
    let mut repos = writer.repos(project).await?;
    if repos.is_empty() {
        return Err(StoreError::Constraint(PINS_NEED_A_REPO.to_owned()));
    }
    repos.sort_by_key(|repo| (!repo.is_primary, repo.id));
    // Review A-L7: with the branch it was read on, so the refusal below names it without a lookup.
    let mut best: Option<(Repo, String, Head)> = None;
    let mut problem: Option<String> = None;
    // Review L6: the repos read here without an answer, named when a path is missing.
    let mut unread: Vec<String> = Vec::new();
    for repo in repos {
        // MOD-145: a folder has no branch and holds no pin.
        let Some(branch) = repo.default_branch.clone() else {
            continue;
        };
        let Some(path) = checkout(writer, repo.id, here).await? else {
            continue;
        };
        match head_holding(path, branch.clone(), paths.clone()).await {
            Ok(Some(head)) => {
                if best
                    .as_ref()
                    .is_none_or(|(_, _, kept)| head.held.len() > kept.held.len())
                {
                    best = Some((repo, branch, head));
                }
            }
            Ok(None) => {
                problem.get_or_insert_with(|| no_head_here(&repo.name, &branch));
                unread.push(repo.name);
            }
            Err(err) => {
                problem.get_or_insert_with(|| unreadable_here(&repo.name, &err));
                unread.push(repo.name);
            }
        }
    }
    let Some((repo, branch, head)) = best else {
        return Err(StoreError::Constraint(
            problem.unwrap_or_else(|| NO_CHECKOUT_HERE.to_owned()),
        ));
    };
    if head.held.len() < paths.len() {
        let missing: Vec<String> = paths
            .iter()
            .filter(|path| !head.held.contains(path))
            .cloned()
            .collect();
        return Err(StoreError::Constraint(not_at_head(
            &repo.name, &branch, &missing, &unread,
        )));
    }
    Ok(NewMemoryPin {
        repo_id: repo.id,
        commit: head.commit,
        paths,
    })
}

/// The writer, or the refusal every memory write answers offline, before anything is sent.
fn write_access(backend: &Backend) -> Result<Writer> {
    backend
        .writer()
        .ok_or_else(|| StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()))
}

/// [`StoreReply::MemoryWritten`]: the write landed, so a failed re-read is carried, not raised.
async fn written(
    backend: &Backend,
    project: ProjectId,
    all: bool,
    landed: MemoryWrite,
) -> StoreReply {
    let entries = match backend.memory_entries(project, states(all)).await {
        Ok(Some(entries)) => Ok(entries),
        Ok(None) => Err(DATABASE_UNREACHABLE.to_owned()),
        Err(error) => Err(error.to_string()),
    };
    StoreReply::MemoryWritten {
        project,
        written: landed,
        entries,
    }
}

/// [`StoreReply::MemoryStale`]: nothing was written; the head and the list as they are now.
async fn stale(
    backend: &Backend,
    project: ProjectId,
    all: bool,
    head: MemoryEntry,
) -> Result<StoreReply> {
    let entries = backend
        .memory_entries(project, states(all))
        .await?
        .unwrap_or_default();
    Ok(StoreReply::MemoryStale {
        project,
        head: Box::new(head),
        entries,
    })
}

/// D21: a create or amend refused with a `Constraint`. The live entry whose folded subject is
/// `subject`'s, other than `except`, is the holder; with none, the refusal stays the store's.
async fn clash(
    backend: &Backend,
    project: ProjectId,
    subject: &str,
    except: Option<MemoryEntryId>,
    refusal: String,
) -> Result<StoreReply> {
    let key = memory_subject_key(subject);
    let live = backend
        .memory_entries(project, states(false))
        .await?
        .unwrap_or_default();
    match live
        .into_iter()
        .find(|entry| Some(entry.id) != except && memory_subject_key(&entry.subject) == key)
    {
        Some(existing) => Ok(StoreReply::MemorySubjectTaken {
            project,
            existing: Box::new(existing),
        }),
        None => Err(StoreError::Constraint(refusal)),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DETAIL_NAME, MemoryWrite, NO_CHECKOUT_HERE, PIN_NO_HEAD, PIN_NOT_CHECKED_OUT,
        PIN_PATH_GONE, PIN_REPO_GONE, PINS_NEED_A_REPO, PinMove, READ_NAME, REQUEST_NAMES,
        WRITE_NAMES, is_write, not_at_head, pin_move, serve, states,
    };
    use crate::store_worker::{self, StoreReply, StoreRequest};
    use chrono::Utc;
    use htui_core::fixtures::ids;
    use htui_core::model::{
        BoxId, CAPTURE_KEY, IndexedCollection, MemoryBody, MemoryCitation, MemoryEntry,
        MemoryEntryId, MemoryEvidence, MemoryFacts, MemoryKind, MemoryNeighbour,
        MemoryNeighbourCheck, MemoryNeighbourScore, MemoryPin, MemoryPinChange, MemoryState,
        MemorySubject, NewMemoryPin, NewRepo, NewRunMemory, NewRunStep, ProjectId, Repo,
        RepoBoxPath, RepoId, RunMemoryWrite, StepId, StepRole,
    };
    use htui_core::scrub::MinimalScrubber;
    use htui_core::store::{
        MEMORY_FACTS_PERSON_ONLY, MemStore, MemoryNeighbourStore as _, ReadStore as _, StepFence,
        StoreError, WriteStore as _,
    };
    use htui_orch::isolate::git::testkit::{commit_file, commit_removal, repo_with_one_commit};
    use htui_orch::isolate::git::{branch_target, repo_facts};
    use htui_store::{Backend, CacheStore, DATABASE_UNREACHABLE};
    use serde_json::json;
    use tempfile::TempDir;

    fn demo() -> Backend {
        Backend::memory(MemStore::demo())
    }

    fn subject(text: &str) -> MemorySubject {
        MemorySubject::new(text, &MinimalScrubber::new([])).expect("a clean subject")
    }

    fn body(text: &str) -> MemoryBody {
        MemoryBody::new(text, &MinimalScrubber::new([])).expect("a clean body")
    }

    fn create(project: ProjectId, all: bool, title: &str) -> StoreRequest {
        StoreRequest::CreateMemoryEntry {
            project,
            all,
            kind: MemoryKind::Fact,
            subject: subject(title),
            body: body("Body text."),
        }
    }

    fn amend(id: MemoryEntryId, expected: i32, title: &str, text: &str) -> StoreRequest {
        StoreRequest::AmendMemoryEntry {
            project: ids::PROJECT_HTUI,
            all: false,
            id,
            expected,
            kind: MemoryKind::Gotcha,
            subject: subject(title),
            body: body(text),
        }
    }

    fn retire(id: MemoryEntryId, expected: i32) -> StoreRequest {
        StoreRequest::RetireMemoryEntry {
            project: ids::PROJECT_HTUI,
            all: false,
            id,
            expected,
        }
    }

    fn supersede(old: MemoryEntryId, expected: i32, title: &str) -> StoreRequest {
        StoreRequest::SupersedeMemoryEntry {
            project: ids::PROJECT_HTUI,
            all: false,
            old,
            expected,
            kind: MemoryKind::Decision,
            subject: subject(title),
            body: body("The replacement."),
        }
    }

    fn detail(id: MemoryEntryId) -> StoreRequest {
        StoreRequest::MemoryDetail {
            project: ids::PROJECT_HTUI,
            id,
        }
    }

    fn reconfirm(id: MemoryEntryId, expected: i32) -> StoreRequest {
        StoreRequest::ReconfirmMemoryEntry {
            project: ids::PROJECT_HTUI,
            all: false,
            id,
            expected,
        }
    }

    fn trust(id: MemoryEntryId, expected: i32, trusted: bool) -> StoreRequest {
        StoreRequest::SetMemoryTrusted {
            project: ids::PROJECT_HTUI,
            all: false,
            id,
            expected,
            trusted,
        }
    }

    fn facts(id: MemoryEntryId, expected: i32, paths: &[&str], keys: &[&str]) -> StoreRequest {
        StoreRequest::SetMemoryFacts {
            project: ids::PROJECT_HTUI,
            all: false,
            id,
            expected,
            paths: paths.iter().map(|path| (*path).to_owned()).collect(),
            keys: keys.iter().map(|key| (*key).to_owned()).collect(),
        }
    }

    /// A store and the demo backend over it, so a test can seed rows the worker never writes.
    fn seeded() -> (MemStore, Backend) {
        let store = MemStore::demo();
        (store.clone(), Backend::memory(store))
    }

    /// A repo of `htui` named `name`, its checkout on the demo box: a fresh repository whose one
    /// commit holds `f`. The branch is read from the repository, never assumed (A12).
    async fn checkout(store: &MemStore, name: &str, primary: bool) -> (TempDir, Repo) {
        let dir = tempfile::tempdir().expect("a checkout directory");
        repo_with_one_commit(dir.path());
        let branch = repo_facts(dir.path())
            .expect("the repository reads")
            .and_then(|facts| facts.branch)
            .expect("HEAD names a branch");
        let repo = store
            .create_repo(NewRepo {
                id: RepoId::new(),
                project_id: ids::PROJECT_HTUI,
                name: name.to_owned(),
                remote_url: None,
                default_branch: Some(branch),
                is_primary: primary,
                vcs: htui_core::model::Vcs::Git,
            })
            .await
            .expect("the repo lands");
        store
            .upsert_repo_box_path(&RepoBoxPath {
                repo_id: repo.id,
                box_id: ids::BOX,
                local_path: dir.path().display().to_string(),
                updated_at: Utc::now(),
            })
            .await
            .expect("the checkout lands");
        (dir, repo)
    }

    /// The head of `repo`'s default branch in `dir`.
    fn head_of(dir: &TempDir, repo: &Repo) -> String {
        branch_target(
            dir.path(),
            repo.default_branch.as_deref().expect("a git repo"),
        )
        .expect("the branch reads")
        .expect("the branch has a head")
    }

    /// The entry `id` in every state, as the store holds it now.
    async fn stored(backend: &Backend, id: MemoryEntryId) -> MemoryEntry {
        entries(backend, true)
            .await
            .into_iter()
            .find(|entry| entry.id == id)
            .expect("the entry is listed")
    }

    /// Pins `entry` to `repo` at `commit` over `paths`, through the store, from the demo box.
    async fn pin(
        store: &MemStore,
        entry: &MemoryEntry,
        repo: &Repo,
        commit: &str,
        paths: &[&str],
    ) -> MemoryEntry {
        pin_from(store, entry, repo, commit, paths, Some(ids::BOX)).await
    }

    /// As [`pin`], from box `from`.
    async fn pin_from(
        store: &MemStore,
        entry: &MemoryEntry,
        repo: &Repo,
        commit: &str,
        paths: &[&str],
        from: Option<BoxId>,
    ) -> MemoryEntry {
        let facts = MemoryFacts {
            pin: MemoryPinChange::Set(NewMemoryPin {
                repo_id: repo.id,
                commit: commit.to_owned(),
                paths: paths.iter().map(|path| (*path).to_owned()).collect(),
            }),
            requirement_keys: Vec::new(),
        };
        match store
            .set_memory_facts(entry.id, entry.version, facts, ids::USER, from)
            .await
            .expect("the pin lands")
        {
            htui_core::model::MemoryUpdate::Updated(row) => row,
            other => panic!("the pin answered {other:?}"),
        }
    }

    /// A run's entry, written by a capture stage of the demo's `RUN_1`.
    async fn run_entry(store: &MemStore, title: &str) -> MemoryEntry {
        let step = store
            .create_step(NewRunStep {
                id: StepId::new(),
                run_id: ids::RUN_1,
                position: -4,
                attempt: 1,
                fanout_index: 0,
                phase_name: "capture".to_owned(),
                agent_id: Some(ids::AGENT_CLAUDE),
                model: Some("light".to_owned()),
                role: StepRole::Stage,
                parent_step_id: None,
                node_key: Some(CAPTURE_KEY.to_owned()),
            })
            .await
            .expect("the capture step lands")
            .id;
        let new = NewRunMemory {
            id: MemoryEntryId::new(),
            kind: MemoryKind::Gotcha,
            subject: subject(title),
            body: body("Written by a run."),
            evidence: MemoryEvidence {
                citations: vec![MemoryCitation {
                    step_id: step,
                    quote: "a quote".to_owned(),
                }],
            },
            commit: None,
            pin: None,
            requirements: Vec::new(),
            carry_stamps: Vec::new(),
            supersedes: None,
        };
        match store
            .write_run_memory(StepFence::Unleased, step, new)
            .await
            .expect("the run's entry lands")
        {
            RunMemoryWrite::Created(row) => row,
            other => panic!("the capture answered {other:?}"),
        }
    }

    /// Creates `title` in `htui` and answers the landed entry.
    async fn created(backend: &Backend, title: &str) -> MemoryEntry {
        match serve(backend, &create(ids::PROJECT_HTUI, false, title)).await {
            Ok(StoreReply::MemoryWritten {
                written: MemoryWrite::Created { id },
                entries: Ok(entries),
                ..
            }) => entries
                .into_iter()
                .find(|entry| entry.id == id)
                .expect("the re-read holds the new entry"),
            other => panic!("the create answered {other:?}"),
        }
    }

    async fn entries(backend: &Backend, all: bool) -> Vec<MemoryEntry> {
        match serve(
            backend,
            &StoreRequest::MemoryEntries {
                project: ids::PROJECT_HTUI,
                all,
            },
        )
        .await
        {
            Ok(StoreReply::Memory {
                entries: Some(entries),
                ..
            }) => entries,
            other => panic!("the read answered {other:?}"),
        }
    }

    #[test]
    fn request_names_match_the_name_arms() {
        let id = MemoryEntryId::new();
        let samples = [
            StoreRequest::MemoryEntries {
                project: ids::PROJECT_HTUI,
                all: false,
            },
            create(ids::PROJECT_HTUI, false, "A subject"),
            amend(id, 1, "A subject", "A body."),
            retire(id, 1),
            supersede(id, 1, "A subject"),
            detail(id),
            reconfirm(id, 1),
            trust(id, 1, true),
            facts(id, 1, &["src"], &["R-X-1"]),
        ];
        let names: Vec<&str> = samples.iter().map(StoreRequest::name).collect();
        assert_eq!(names, REQUEST_NAMES);
        assert_eq!(READ_NAME, REQUEST_NAMES[0]);
        assert_eq!(DETAIL_NAME, REQUEST_NAMES[5]);
        // A3: the two reads are the list and the detail; the other seven write.
        for (index, name) in REQUEST_NAMES.iter().enumerate() {
            assert_eq!(is_write(name), index != 0 && index != 5, "{name}");
        }
        assert_eq!(WRITE_NAMES.len(), 7);
        assert!(!is_write("requirements"));

        let outcomes = [
            (MemoryWrite::Created { id }, 1),
            (MemoryWrite::Amended { id, version: 2 }, 2),
            (MemoryWrite::Retired { id }, 3),
            (MemoryWrite::Superseded { old: id, new: id }, 4),
            (
                MemoryWrite::Reconfirmed {
                    id,
                    pin: PinMove::Kept { why: PIN_PATH_GONE },
                },
                6,
            ),
            (MemoryWrite::Trusted { id, trusted: true }, 7),
            (MemoryWrite::FactsSet { id }, 8),
        ];
        for (outcome, at) in outcomes {
            assert_eq!(outcome.name(), samples[at].name(), "{outcome:?}");
            assert_eq!(outcome.entry(), id, "{outcome:?}");
        }
    }

    /// A3: paths and keys are not secrets, so the facts request prints them.
    #[test]
    fn a_facts_request_prints_its_paths_and_keys() {
        let shown = format!(
            "{:?}",
            facts(MemoryEntryId::new(), 3, &["src/lib.rs"], &["R-X-1"])
        );

        assert!(
            shown.contains("src/lib.rs") && shown.contains("R-X-1"),
            "{shown}"
        );
    }

    /// `StoreRequest` derives `Debug`; a subject and a body are user prose, so a request prints
    /// their lengths only.
    #[test]
    fn a_memory_request_prints_lengths_only() {
        let request = StoreRequest::CreateMemoryEntry {
            project: ids::PROJECT_HTUI,
            all: false,
            kind: MemoryKind::Lesson,
            subject: subject("private subject"),
            body: body("secret body"),
        };

        let shown = format!("{request:?}");

        assert!(!shown.contains("private"), "{shown}");
        assert!(!shown.contains("secret"), "{shown}");
        assert!(
            shown.contains("len: 15") && shown.contains("len: 11"),
            "{shown}"
        );
        assert!(shown.contains("Lesson"), "the kind is not prose: {shown}");
    }

    #[test]
    fn states_are_the_live_two_unless_all() {
        assert_eq!(
            states(false),
            Some(vec![MemoryState::Active, MemoryState::Suspect])
        );
        assert_eq!(states(true), None);
    }

    #[tokio::test]
    async fn entries_reads_live_by_default_and_every_state_with_all() {
        let backend = demo();
        let kept = created(&backend, "Kept").await;
        let gone = created(&backend, "Gone").await;
        let reply = serve(&backend, &retire(gone.id, gone.version)).await;
        assert!(
            matches!(reply, Ok(StoreReply::MemoryWritten { .. })),
            "{reply:?}"
        );

        let live = entries(&backend, false).await;
        let every = entries(&backend, true).await;

        assert_eq!(
            live.iter().map(|entry| entry.id).collect::<Vec<_>>(),
            [kept.id]
        );
        assert_eq!(every.len(), 2);
        assert!(
            every
                .iter()
                .any(|entry| entry.id == gone.id && entry.state == MemoryState::Retired)
        );
    }

    #[tokio::test]
    async fn create_answers_written_with_the_fresh_list() {
        let backend = demo();

        let reply = serve(&backend, &create(ids::PROJECT_HTUI, false, "Build cache"))
            .await
            .expect("the create lands");

        let StoreReply::MemoryWritten {
            project,
            written: MemoryWrite::Created { id },
            entries: Ok(entries),
        } = reply
        else {
            panic!("the create answered {reply:?}")
        };
        assert_eq!(project, ids::PROJECT_HTUI);
        let row = entries
            .iter()
            .find(|entry| entry.id == id)
            .expect("the re-read holds it");
        assert_eq!(row.subject, "Build cache");
        assert_eq!(row.kind, MemoryKind::Fact);
        assert_eq!(row.version, 1);
    }

    #[tokio::test]
    async fn a_create_on_a_taken_subject_answers_the_holder() {
        let backend = demo();
        let holder = created(&backend, "Build cache").await;

        let reply = serve(&backend, &create(ids::PROJECT_HTUI, false, " build CACHE ")).await;

        match reply {
            Ok(StoreReply::MemorySubjectTaken { project, existing }) => {
                assert_eq!(project, ids::PROJECT_HTUI);
                assert_eq!(existing.id, holder.id);
            }
            other => panic!("a taken subject answers the holder, not {other:?}"),
        }
        assert_eq!(
            entries(&backend, true).await.len(),
            1,
            "nothing was written"
        );
    }

    #[tokio::test]
    async fn an_amend_onto_another_entrys_subject_answers_the_holder_not_itself() {
        let backend = demo();
        let alpha = created(&backend, "Alpha").await;
        let beta = created(&backend, "Beta").await;

        let reply = serve(&backend, &amend(beta.id, beta.version, "ALPHA", "Body.")).await;

        match reply {
            Ok(StoreReply::MemorySubjectTaken { existing, .. }) => {
                assert_eq!(existing.id, alpha.id);
            }
            other => panic!("the amend answers the holder, not {other:?}"),
        }
    }

    #[tokio::test]
    async fn an_amend_keeping_its_own_subject_is_no_clash() {
        let backend = demo();
        let alpha = created(&backend, "Alpha").await;

        let reply = serve(
            &backend,
            &amend(alpha.id, alpha.version, "alpha", "New body."),
        )
        .await;

        match reply {
            Ok(StoreReply::MemoryWritten {
                written: MemoryWrite::Amended { id, version },
                entries: Ok(entries),
                ..
            }) => {
                assert_eq!((id, version), (alpha.id, 2));
                let row = entries.iter().find(|entry| entry.id == id).expect("listed");
                assert_eq!(
                    (row.subject.as_str(), row.body.as_str()),
                    ("alpha", "New body.")
                );
                assert_eq!(row.kind, MemoryKind::Gotcha);
            }
            other => panic!("the amend lands, not {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_stale_amend_answers_stale_with_the_head() {
        let backend = demo();
        let alpha = created(&backend, "Alpha").await;
        let first = serve(&backend, &amend(alpha.id, 1, "Alpha", "Mine.")).await;
        assert!(
            matches!(first, Ok(StoreReply::MemoryWritten { .. })),
            "{first:?}"
        );

        let again = serve(&backend, &amend(alpha.id, 1, "Alpha", "Theirs.")).await;

        match again {
            Ok(StoreReply::MemoryStale {
                project,
                head,
                entries,
            }) => {
                assert_eq!(project, ids::PROJECT_HTUI);
                assert_eq!((head.id, head.version), (alpha.id, 2));
                assert_eq!(head.body, "Mine.", "nothing was written");
                assert_eq!(entries.len(), 1);
            }
            other => panic!("a stale amend answers stale, not {other:?}"),
        }
        let stale_retire = serve(&backend, &retire(alpha.id, 1)).await;
        assert!(
            matches!(stale_retire, Ok(StoreReply::MemoryStale { .. })),
            "{stale_retire:?}"
        );
        let stale_supersede = serve(&backend, &supersede(alpha.id, 1, "Alpha")).await;
        assert!(
            matches!(stale_supersede, Ok(StoreReply::MemoryStale { .. })),
            "{stale_supersede:?}"
        );
    }

    #[tokio::test]
    async fn retire_and_supersede_answer_written() {
        let backend = demo();
        let alpha = created(&backend, "Alpha").await;
        let beta = created(&backend, "Beta").await;

        let retired = serve(&backend, &retire(alpha.id, alpha.version)).await;
        let replaced = serve(&backend, &supersede(beta.id, beta.version, "Beta")).await;

        match retired {
            Ok(StoreReply::MemoryWritten {
                written: MemoryWrite::Retired { id },
                entries: Ok(entries),
                ..
            }) => {
                assert_eq!(id, alpha.id);
                assert!(
                    entries.iter().all(|entry| entry.id != alpha.id),
                    "live only"
                );
            }
            other => panic!("the retire lands, not {other:?}"),
        }
        match replaced {
            Ok(StoreReply::MemoryWritten {
                written: MemoryWrite::Superseded { old, new },
                entries: Ok(entries),
                ..
            }) => {
                assert_eq!(old, beta.id);
                let ids: Vec<MemoryEntryId> = entries.iter().map(|entry| entry.id).collect();
                assert_eq!(ids, [new]);
                assert_eq!(entries[0].kind, MemoryKind::Decision);
            }
            other => panic!("the supersede lands, not {other:?}"),
        }
    }

    /// A `Constraint` with no live holder (here: an amend of a retired entry) stays the store's
    /// refusal, answered `Failed` by the worker.
    #[tokio::test]
    async fn a_refusal_with_no_live_holder_stays_failed() {
        let backend = demo();
        let alpha = created(&backend, "Alpha").await;
        let reply = serve(&backend, &retire(alpha.id, alpha.version)).await;
        assert!(
            matches!(reply, Ok(StoreReply::MemoryWritten { .. })),
            "{reply:?}"
        );

        let request = amend(alpha.id, 2, "Alpha", "Body.");
        assert!(
            matches!(
                serve(&backend, &request).await,
                Err(StoreError::Constraint(_))
            ),
            "a closed entry is the store's refusal"
        );
        match store_worker::serve(&backend, &request).await {
            StoreReply::Failed { request, .. } => assert_eq!(request, "amend_memory_entry"),
            other => panic!("answered {other:?}"),
        }
    }

    #[tokio::test]
    async fn offline_reads_answer_none_and_every_write_is_refused_before_sending() {
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "memory-offline", 1)
            .await
            .expect("open a throwaway mirror");
        let backend = Backend::Offline { cache, since: None };

        match serve(
            &backend,
            &StoreRequest::MemoryEntries {
                project: ids::PROJECT_HTUI,
                all: false,
            },
        )
        .await
        {
            Ok(StoreReply::Memory { project, entries }) => {
                assert_eq!(project, ids::PROJECT_HTUI);
                assert_eq!(entries, None);
            }
            other => panic!("the offline read answers None, not {other:?}"),
        }

        let id = MemoryEntryId::new();
        let writes = [
            create(ids::PROJECT_HTUI, false, "A subject"),
            amend(id, 1, "A subject", "A body."),
            retire(id, 1),
            supersede(id, 1, "A subject"),
            // D6, D11: the detail reads unmirrored rows, so it is refused offline as a write is.
            detail(id),
            reconfirm(id, 1),
            trust(id, 1, false),
            facts(id, 1, &["f"], &[]),
        ];
        for write in &writes {
            assert_eq!(
                serve(&backend, write).await.err(),
                Some(StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned())),
                "{}",
                write.name()
            );
            match store_worker::serve(&backend, write).await {
                StoreReply::Failed { request, message } => {
                    assert_eq!(request, write.name());
                    assert!(message.contains(DATABASE_UNREACHABLE), "{message}");
                }
                other => panic!("an offline {} is refused, not {other:?}", write.name()),
            }
        }
    }

    #[tokio::test]
    async fn a_foreign_request_is_named() {
        let backend = demo();

        assert_eq!(
            serve(&backend, &StoreRequest::Workspaces).await.err(),
            Some(StoreError::Backend(
                "not a memory request: workspaces".to_owned()
            ))
        );
    }

    /// The shell's `serve` routes the nine here: a read answers `Memory`, the detail answers
    /// `MemoryDetail`, and each write lands.
    #[tokio::test]
    async fn try_serve_routes_the_nine() {
        let backend = demo();
        let read = StoreRequest::MemoryEntries {
            project: ids::PROJECT_HTUI,
            all: true,
        };
        assert!(matches!(
            store_worker::serve(&backend, &read).await,
            StoreReply::Memory {
                entries: Some(_),
                ..
            }
        ));
        let StoreReply::MemoryWritten {
            written: MemoryWrite::Created { id },
            ..
        } = store_worker::serve(&backend, &create(ids::PROJECT_HTUI, false, "Alpha")).await
        else {
            panic!("the create is routed")
        };
        match store_worker::serve(&backend, &detail(id)).await {
            StoreReply::MemoryDetail {
                project,
                id: read,
                detail,
            } => {
                assert_eq!((project, read), (ids::PROJECT_HTUI, id));
                assert_eq!(detail.revisions.len(), 1);
            }
            other => panic!("the detail answered {other:?}"),
        }
        let writes = [
            (reconfirm(id, 1), "reconfirm_memory_entry"),
            (trust(id, 2, true), "set_memory_trusted"),
            (facts(id, 3, &[], &[]), "set_memory_facts"),
            (amend(id, 4, "Alpha", "Two."), "amend_memory_entry"),
            (supersede(id, 5, "Alpha"), "supersede_memory_entry"),
        ];
        for (write, name) in writes {
            match store_worker::serve(&backend, &write).await {
                StoreReply::MemoryWritten { written, .. } => assert_eq!(written.name(), name),
                other => panic!("{name} answered {other:?}"),
            }
        }
        let live = entries(&backend, false).await;
        let StoreReply::MemoryWritten { written, .. } =
            store_worker::serve(&backend, &retire(live[0].id, live[0].version)).await
        else {
            panic!("the retire is routed")
        };
        assert_eq!(written.name(), "retire_memory_entry");
    }

    /// The landed write's outcome, or a panic naming what came instead.
    async fn landed(backend: &Backend, request: &StoreRequest) -> MemoryWrite {
        match serve(backend, request).await {
            Ok(StoreReply::MemoryWritten {
                written,
                entries: Ok(_),
                ..
            }) => written,
            other => panic!("{} answered {other:?}", request.name()),
        }
    }

    /// The constraint `request` is refused with, through the worker's `serve`; the shell's
    /// `serve` answers it as `Failed` naming the request.
    async fn refused(backend: &Backend, request: &StoreRequest) -> String {
        let refusal = match serve(backend, request).await {
            Err(StoreError::Constraint(refusal)) => refusal,
            other => panic!("{} answered {other:?}", request.name()),
        };
        match store_worker::serve(backend, request).await {
            StoreReply::Failed {
                request: name,
                message,
            } => {
                assert_eq!(name, request.name());
                assert!(message.contains(&refusal), "{message}");
            }
            other => panic!("{} answered {other:?}", request.name()),
        }
        refusal
    }

    /// D6: the detail answers the entry's revisions in version order, the runs that showed it,
    /// the project's repo names and the provenance item's key.
    #[tokio::test]
    async fn detail_answers_revisions_showings_repos_and_the_item_key() {
        let (store, backend) = seeded();
        let (_dir, repo) = checkout(&store, "core", true).await;
        let entry = run_entry(&store, "Linker").await;
        let trusted = landed(&backend, &trust(entry.id, entry.version, true)).await;
        assert_eq!(
            trusted,
            MemoryWrite::Trusted {
                id: entry.id,
                trusted: true
            }
        );
        let trim = json!({
            "v": 7,
            "sections": [],
            "memory": { "shown": [{ "id": entry.id.to_string(), "version": 1 }], "total": 1 },
        });
        store
            .set_step_prompt(StepFence::Unleased, ids::STEP_PRD, "sha256:shown", &trim)
            .await
            .expect("the prompt record lands");
        let run = store
            .run(ids::RUN_1)
            .await
            .expect("the run reads")
            .expect("RUN_1 exists");
        let item = store
            .item(run.item_id.expect("RUN_1 has an item"))
            .await
            .expect("the item reads")
            .expect("the item exists");

        let reply = serve(&backend, &detail(entry.id)).await;

        let Ok(StoreReply::MemoryDetail {
            project,
            id,
            detail: answer,
        }) = reply
        else {
            panic!("the detail answered {reply:?}")
        };
        assert_eq!((project, id), (ids::PROJECT_HTUI, entry.id));
        assert_eq!(
            answer
                .revisions
                .iter()
                .map(|revision| revision.version)
                .collect::<Vec<_>>(),
            [1, 2]
        );
        assert_eq!(
            answer
                .showings
                .iter()
                .map(|showing| (showing.run_id, showing.steps))
                .collect::<Vec<_>>(),
            [(ids::RUN_1, 1)]
        );
        assert_eq!(answer.repos, [(repo.id, "core".to_owned())]);
        assert_eq!(answer.item_key.as_deref(), Some(item.key.as_str()));

        let person = created(&backend, "Mine").await;
        let Ok(StoreReply::MemoryDetail { detail: answer, .. }) =
            serve(&backend, &detail(person.id)).await
        else {
            panic!("the person's detail is answered")
        };
        assert_eq!(answer.item_key, None, "a person's entry has no item");
        assert!(answer.showings.is_empty());
    }

    /// MOD-167 M2 S8, S10: the detail answers `neighbours: None` before any check of the entry's
    /// version, then the neighbour's current subject, state and cosine once one is recorded.
    #[tokio::test]
    async fn detail_answers_the_nearest_entries_or_none_before_a_check() {
        let backend = demo();
        let entry = created(&backend, "Linker").await;
        let near = created(&backend, "Shader dir").await;
        let neighbours = |reply: Result<StoreReply, StoreError>| match reply {
            Ok(StoreReply::MemoryDetail { detail, .. }) => detail.neighbours,
            other => panic!("the detail answered {other:?}"),
        };

        assert_eq!(
            neighbours(serve(&backend, &detail(entry.id)).await),
            None,
            "no check has run"
        );

        backend
            .record_memory_neighbours(&MemoryNeighbourCheck {
                entry: entry.id,
                version: entry.version,
                collection: IndexedCollection::Workspace(ids::WORKSPACE_PLATFORM),
                embedder: json!({ "model": "mem-terms" }),
                neighbours: vec![MemoryNeighbourScore {
                    entry: near.id,
                    cosine: 0.912,
                }],
            })
            .await
            .expect("the check lands");

        assert_eq!(
            neighbours(serve(&backend, &detail(entry.id)).await),
            Some(vec![MemoryNeighbour {
                entry: near.id,
                subject: near.subject.clone(),
                state: near.state,
                cosine: 0.912,
            }])
        );
    }

    #[tokio::test]
    async fn trust_toggles_and_answers_trusted() {
        let backend = demo();
        let alpha = created(&backend, "Alpha").await;

        let on = landed(&backend, &trust(alpha.id, 1, true)).await;
        assert_eq!(
            on,
            MemoryWrite::Trusted {
                id: alpha.id,
                trusted: true
            }
        );
        assert!(stored(&backend, alpha.id).await.freshness.trusted);

        let off = landed(&backend, &trust(alpha.id, 2, false)).await;
        assert_eq!(
            off,
            MemoryWrite::Trusted {
                id: alpha.id,
                trusted: false
            }
        );
        let row = stored(&backend, alpha.id).await;
        assert!(!row.freshness.trusted);
        assert_eq!(row.version, 3);
    }

    #[tokio::test]
    async fn reconfirm_of_an_unpinned_entry_answers_unpinned() {
        let backend = demo();
        let alpha = created(&backend, "Alpha").await;

        let written = landed(&backend, &reconfirm(alpha.id, alpha.version)).await;

        assert_eq!(
            written,
            MemoryWrite::Reconfirmed {
                id: alpha.id,
                pin: PinMove::Unpinned
            }
        );
        assert_eq!(stored(&backend, alpha.id).await.version, 2);
    }

    /// D5: a pin whose repo is checked out here and whose every path is at the head moves to the
    /// head; with a path gone it stays, and the outcome says why.
    #[tokio::test]
    async fn reconfirm_moves_a_held_pin_to_the_head_and_keeps_one_with_a_path_gone() {
        let (store, backend) = seeded();
        let (dir, repo) = checkout(&store, "core", true).await;
        let first = head_of(&dir, &repo);
        commit_file(dir.path(), "g", "second\n", "two");
        let alpha = created(&backend, "Alpha").await;
        let alpha = pin(&store, &alpha, &repo, &first, &["f", "g"]).await;
        let head = head_of(&dir, &repo);
        assert_ne!(head, first);

        let moved = landed(&backend, &reconfirm(alpha.id, alpha.version)).await;

        assert_eq!(
            moved,
            MemoryWrite::Reconfirmed {
                id: alpha.id,
                pin: PinMove::Moved
            }
        );
        let row = stored(&backend, alpha.id).await;
        let held = row.freshness.pin.expect("still pinned");
        assert_eq!(held.commit, head, "the pin moved to the head");
        assert_eq!(held.box_id, Some(ids::BOX));

        commit_removal(dir.path(), "g", "three");
        let kept = landed(&backend, &reconfirm(row.id, row.version)).await;

        assert_eq!(
            kept,
            MemoryWrite::Reconfirmed {
                id: alpha.id,
                pin: PinMove::Kept { why: PIN_PATH_GONE }
            }
        );
        let row = stored(&backend, alpha.id).await;
        assert_eq!(
            row.freshness.pin.expect("still pinned").commit,
            head,
            "a pin whose path is gone stays where it was"
        );
    }

    /// D5: the pin goes to the repo whose head holds the most paths; the primary does not win
    /// when another repo holds every path.
    #[tokio::test]
    async fn set_facts_pins_the_repo_whose_head_holds_every_path() {
        let (store, backend) = seeded();
        let (_main_dir, _main) = checkout(&store, "main-repo", true).await;
        let (dir, other) = checkout(&store, "other", false).await;
        commit_file(dir.path(), "g", "two\n", "two");
        let head = head_of(&dir, &other);
        let alpha = created(&backend, "Alpha").await;

        let written = landed(
            &backend,
            &facts(alpha.id, alpha.version, &["./g", "f"], &[]),
        )
        .await;

        assert_eq!(written, MemoryWrite::FactsSet { id: alpha.id });
        let held = stored(&backend, alpha.id)
            .await
            .freshness
            .pin
            .expect("pinned");
        assert_eq!(held.repo_id, Some(other.id));
        assert_eq!(held.commit, head);
        assert_eq!(held.paths, ["g", "f"], "normalised, in the order given");
        assert_eq!(held.box_id, Some(ids::BOX));

        let cleared = stored(&backend, alpha.id).await;
        let written = landed(&backend, &facts(alpha.id, cleared.version, &[], &[])).await;
        assert_eq!(written, MemoryWrite::FactsSet { id: alpha.id });
        assert_eq!(
            stored(&backend, alpha.id).await.freshness.pin,
            None,
            "no paths clears the pin"
        );
    }

    /// D5: a person is told rather than trimmed: unless the chosen repo holds every path, nothing
    /// is written and the refusal names the missing ones.
    #[tokio::test]
    async fn a_missing_path_refuses_naming_it_and_writes_nothing() {
        let (store, backend) = seeded();
        let (_dir, repo) = checkout(&store, "core", true).await;
        let alpha = created(&backend, "Alpha").await;

        let refusal = refused(
            &backend,
            &facts(alpha.id, alpha.version, &["f", "nope", "gone/x"], &[]),
        )
        .await;

        assert_eq!(
            refusal,
            not_at_head(
                "core",
                repo.default_branch.as_deref().expect("a git repo"),
                &["nope".to_owned(), "gone/x".to_owned()],
                &[]
            )
        );
        assert!(refusal.contains("nope, gone/x"), "{refusal}");
        assert!(refusal.ends_with("nothing was written"), "{refusal}");
        let row = stored(&backend, alpha.id).await;
        assert_eq!(row.version, alpha.version, "nothing was written");
        assert_eq!(row.freshness.pin, None);
    }

    #[tokio::test]
    async fn pins_need_a_repo_and_a_checkout_here() {
        let (store, backend) = seeded();
        let alpha = created(&backend, "Alpha").await;

        assert_eq!(
            refused(&backend, &facts(alpha.id, alpha.version, &["f"], &[])).await,
            PINS_NEED_A_REPO
        );

        store
            .create_repo(NewRepo {
                id: RepoId::new(),
                project_id: ids::PROJECT_HTUI,
                name: "elsewhere".to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
                is_primary: true,
                vcs: htui_core::model::Vcs::Git,
            })
            .await
            .expect("the repo lands");

        assert_eq!(
            refused(&backend, &facts(alpha.id, alpha.version, &["f"], &[])).await,
            NO_CHECKOUT_HERE
        );
        assert_eq!(stored(&backend, alpha.id).await.version, alpha.version);
    }

    /// D4: pins and keys are a person's entry's; a run's entry is refused by the store.
    #[tokio::test]
    async fn facts_on_a_run_entry_are_the_stores_refusal() {
        let (store, backend) = seeded();
        let entry = run_entry(&store, "Linker").await;

        assert_eq!(
            refused(&backend, &facts(entry.id, entry.version, &[], &[])).await,
            MEMORY_FACTS_PERSON_ONLY
        );
    }

    #[tokio::test]
    async fn a_stale_version_answers_stale_for_the_new_writes() {
        let backend = demo();
        let alpha = created(&backend, "Alpha").await;
        landed(&backend, &trust(alpha.id, 1, true)).await;

        for request in [
            reconfirm(alpha.id, 1),
            trust(alpha.id, 1, false),
            facts(alpha.id, 1, &[], &[]),
        ] {
            match serve(&backend, &request).await {
                Ok(StoreReply::MemoryStale { head, entries, .. }) => {
                    assert_eq!((head.id, head.version), (alpha.id, 2), "{}", request.name());
                    assert_eq!(entries.len(), 1);
                }
                other => panic!("a stale {} answers stale, not {other:?}", request.name()),
            }
        }
        assert_eq!(stored(&backend, alpha.id).await.version, 2);
    }

    /// A repo of `htui` named `name` on branch `branch`, its checkout on the demo box at `dir`,
    /// or nowhere for `None`.
    async fn repo_at(store: &MemStore, name: &str, branch: &str, dir: Option<&TempDir>) -> Repo {
        let repo = store
            .create_repo(NewRepo {
                id: RepoId::new(),
                project_id: ids::PROJECT_HTUI,
                name: name.to_owned(),
                remote_url: None,
                default_branch: Some(branch.to_owned()),
                is_primary: false,
                vcs: htui_core::model::Vcs::Git,
            })
            .await
            .expect("the repo lands");
        if let Some(dir) = dir {
            store
                .upsert_repo_box_path(&RepoBoxPath {
                    repo_id: repo.id,
                    box_id: ids::BOX,
                    local_path: dir.path().display().to_string(),
                    updated_at: Utc::now(),
                })
                .await
                .expect("the checkout lands");
        }
        repo
    }

    /// The key of the demo's `REQ_STO_1`, a requirement of `htui`.
    async fn demo_key(store: &MemStore) -> String {
        store
            .requirement(ids::REQ_STO_1)
            .await
            .expect("the requirement reads")
            .expect("the demo holds it")
            .key
    }

    /// A commit of 40 hex digits no repository holds.
    const ELSEWHERE: &str = "0123456789abcdef0123456789abcdef01234567";

    /// Review M2: a key-only edit sends the pin's paths back (in any order, as typed): the pin
    /// keeps its commit and its box, and no repo is read; changed paths still re-pin at the head.
    #[tokio::test]
    async fn a_key_only_edit_keeps_the_pin_and_changed_paths_repin() {
        let (store, backend) = seeded();
        let (dir, repo) = checkout(&store, "core", true).await;
        commit_file(dir.path(), "g", "two\n", "two");
        let first = head_of(&dir, &repo);
        let alpha = created(&backend, "Alpha").await;
        let alpha = pin_from(&store, &alpha, &repo, &first, &["f", "g"], None).await;
        commit_file(dir.path(), "h", "three\n", "three");
        let head = head_of(&dir, &repo);
        assert_ne!(head, first);
        let key = demo_key(&store).await;

        let written = landed(
            &backend,
            &facts(alpha.id, alpha.version, &["./g", "f"], &[key.as_str()]),
        )
        .await;

        assert_eq!(written, MemoryWrite::FactsSet { id: alpha.id });
        let row = stored(&backend, alpha.id).await;
        let held = row.freshness.pin.clone().expect("still pinned");
        assert_eq!(held.commit, first, "the pin did not move to the head");
        assert_eq!(held.box_id, None, "nor to this box");
        assert_eq!(held.paths, ["f", "g"]);
        assert_eq!(
            row.freshness
                .stamps
                .iter()
                .map(|stamp| stamp.key.as_str())
                .collect::<Vec<_>>(),
            [key.as_str()]
        );

        let written = landed(
            &backend,
            &facts(row.id, row.version, &["f", "g", "h"], &[key.as_str()]),
        )
        .await;

        assert_eq!(written, MemoryWrite::FactsSet { id: alpha.id });
        let held = stored(&backend, alpha.id)
            .await
            .freshness
            .pin
            .expect("pinned");
        assert_eq!(held.commit, head, "changed paths re-pin at the head");
        assert_eq!(held.box_id, Some(ids::BOX));
        assert_eq!(held.paths, ["f", "g", "h"]);
    }

    /// Review M2: a key-only edit lands where no repo of the project is checked out.
    #[tokio::test]
    async fn a_key_only_edit_lands_off_checkout() {
        let (store, backend) = seeded();
        let repo = repo_at(&store, "elsewhere", "main", None).await;
        let alpha = created(&backend, "Alpha").await;
        let alpha = pin(&store, &alpha, &repo, ELSEWHERE, &["f"]).await;
        let key = demo_key(&store).await;

        let written = landed(
            &backend,
            &facts(alpha.id, alpha.version, &["f"], &[key.as_str()]),
        )
        .await;

        assert_eq!(written, MemoryWrite::FactsSet { id: alpha.id });
        let row = stored(&backend, alpha.id).await;
        assert_eq!(row.version, alpha.version + 1);
        let held = row.freshness.pin.expect("still pinned");
        assert_eq!(
            (held.repo_id, held.commit.as_str()),
            (Some(repo.id), ELSEWHERE)
        );
        assert_eq!(
            refused(&backend, &facts(row.id, row.version, &["f", "g"], &[])).await,
            NO_CHECKOUT_HERE,
            "changed paths still need a checkout"
        );
    }

    /// D5: a re-confirm keeps a pin whose repo is gone, not checked out here, or has no head on
    /// its branch, and says which.
    #[tokio::test]
    async fn reconfirm_keeps_a_pin_it_cannot_read_and_says_why() {
        let (store, backend) = seeded();
        let writer = backend.writer().expect("the demo writes");
        let gone = MemoryPin {
            repo_id: None,
            commit: ELSEWHERE.to_owned(),
            paths: vec!["f".to_owned()],
            box_id: None,
        };
        let moved = pin_move(&writer, ids::PROJECT_HTUI, Some(ids::BOX), &gone)
            .await
            .expect("the move reads");
        assert_eq!(moved, (PinMove::Kept { why: PIN_REPO_GONE }, None));

        let away = repo_at(&store, "away", "main", None).await;
        let dir = tempfile::tempdir().expect("a checkout directory");
        repo_with_one_commit(dir.path());
        let headless = repo_at(&store, "headless", "no-such-branch", Some(&dir)).await;
        for (repo, why) in [(away, PIN_NOT_CHECKED_OUT), (headless, PIN_NO_HEAD)] {
            let alpha = created(&backend, &format!("Entry {}", repo.name)).await;
            let alpha = pin(&store, &alpha, &repo, ELSEWHERE, &["f"]).await;

            let kept = landed(&backend, &reconfirm(alpha.id, alpha.version)).await;

            assert_eq!(
                kept,
                MemoryWrite::Reconfirmed {
                    id: alpha.id,
                    pin: PinMove::Kept { why }
                },
                "{}",
                repo.name
            );
            let row = stored(&backend, alpha.id).await;
            assert_eq!(row.version, alpha.version + 1, "the re-confirm landed");
            assert_eq!(row.freshness.pin.expect("pinned").commit, ELSEWHERE);
        }
    }

    /// Review L7: a pin already at the head is re-confirmed as unchanged, not "moved".
    #[tokio::test]
    async fn reconfirm_of_a_pin_at_the_head_answers_unchanged() {
        let (store, backend) = seeded();
        let (dir, repo) = checkout(&store, "core", true).await;
        let head = head_of(&dir, &repo);
        let alpha = created(&backend, "Alpha").await;
        let alpha = pin(&store, &alpha, &repo, &head, &["f"]).await;

        let written = landed(&backend, &reconfirm(alpha.id, alpha.version)).await;

        assert_eq!(
            written,
            MemoryWrite::Reconfirmed {
                id: alpha.id,
                pin: PinMove::Unchanged
            }
        );
        let row = stored(&backend, alpha.id).await;
        assert_eq!(row.version, alpha.version + 1);
        assert_eq!(row.freshness.pin.expect("pinned").commit, head);
    }

    /// D5: when two repos' heads hold as many of the paths, the primary wins over id order.
    #[tokio::test]
    async fn a_tie_pins_the_primary() {
        let (store, backend) = seeded();
        let (_other_dir, other) = checkout(&store, "aaa-other", false).await;
        let (dir, primary) = checkout(&store, "zzz-primary", true).await;
        assert!(other.id < primary.id, "id order alone would pick the other");
        let alpha = created(&backend, "Alpha").await;

        landed(&backend, &facts(alpha.id, alpha.version, &["f"], &[])).await;

        let held = stored(&backend, alpha.id)
            .await
            .freshness
            .pin
            .expect("pinned");
        assert_eq!(held.repo_id, Some(primary.id));
        assert_eq!(held.commit, head_of(&dir, &primary));
    }

    /// Review L6: a refusal for a missing path also names the repos that could not be read, as
    /// they might hold it.
    #[tokio::test]
    async fn a_missing_path_refusal_names_the_repos_not_read() {
        let (store, backend) = seeded();
        let (_dir, repo) = checkout(&store, "core", true).await;
        let dir = tempfile::tempdir().expect("a checkout directory");
        repo_with_one_commit(dir.path());
        repo_at(&store, "headless", "no-such-branch", Some(&dir)).await;
        let alpha = created(&backend, "Alpha").await;

        let refusal = refused(
            &backend,
            &facts(alpha.id, alpha.version, &["f", "nope"], &[]),
        )
        .await;

        assert_eq!(
            refusal,
            not_at_head(
                "core",
                repo.default_branch.as_deref().expect("a git repo"),
                &["nope".to_owned()],
                &["headless".to_owned()]
            )
        );
        assert!(refusal.contains("headless"), "{refusal}");
        assert!(refusal.ends_with("nothing was written"), "{refusal}");
    }
}
