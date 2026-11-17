//! MOD-166 D8: the memory freshness sweep's runner.
//!
//! [`sweep_memory`] reads each project's active and suspect entries and the current version of
//! every requirement their stamps name, asks the pure judge ([`htui_core::freshness::judge`]) on
//! those database facts first, and touches git only for an active, pinned entry the facts left
//! alone or doubted only for its usage (a stale pin outranks usage): the pin's repo head comes from a [`PinProbe`], and a [`PinMemo`] skips the diff when the
//! head is the one an earlier sweep already found unchanged. Then it flags or retires, each write
//! compare-and-set: a [`MemoryUpdate::Diverged`] or a refusal means another box or a person moved
//! first, and is counted and skipped, so two boxes sweeping one project is harmless.
//!
//! [`GitPinProbe`] is the production probe: the local `refs/heads/<default branch>` of the box's
//! checkout (never fetched, so a lagging checkout only delays a flag) and [`Cli::changed_since`]'s
//! three-dot diff.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use chrono::{DateTime, TimeDelta, Utc};
use htui_core::freshness::{PinVerdict, Verdict, judge};
use htui_core::model::{
    BoxId, MemoryEntry, MemoryEntryId, MemoryPin, MemoryState, MemoryUpdate, ProjectId, RepoId,
    RequirementId, SuspectReason,
};
use htui_core::store::{
    MEMORY_ENTRY_NOT_ACTIVE, MEMORY_ENTRY_TRUSTED, MEMORY_NOT_AUTO_RETIRABLE, StoreError,
};

use crate::isolate::git::{self, Cli};
use crate::target::bundle::is_full_hash;

/// A [`PinProbe`] answer, boxed so the trait stays object-safe.
pub type PinFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What a [`PinProbe::check`] found of one pin (D7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PinCheck {
    /// No pinned path changed on the default branch since the pinned commit's merge-base.
    Unchanged,
    /// A pinned path changed.
    Changed,
    /// The box's clone does not hold the pinned commit.
    Missing,
    /// The check could not answer: a git error, or a pin that is not a hash.
    Unknown,
}

/// The sweep's view of the box's checkouts (D8): a repo's default branch head and whether a pin's
/// paths changed since. A test scripts one; [`GitPinProbe`] reads git.
pub trait PinProbe: Send + Sync {
    /// The local head of `repo`'s default branch on this box, or `None` when the box has no
    /// checkout of it or the branch cannot be read.
    fn head<'a>(&'a self, repo: RepoId) -> PinFuture<'a, Option<String>>;

    /// Whether any of `paths` changed between `pinned` and `head` in `repo` (three-dot).
    fn check<'a>(
        &'a self,
        repo: RepoId,
        pinned: &'a str,
        head: &'a str,
        paths: &'a [String],
    ) -> PinFuture<'a, PinCheck>;
}

/// One checkout [`GitPinProbe`] reads: its path on this box and the repo's default branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinCheckout {
    /// The checkout's path on this box.
    pub path: PathBuf,
    /// `repo.default_branch`.
    pub default_branch: String,
}

/// The production [`PinProbe`] (D7): `git::branch_target` for the head and
/// [`Cli::changed_since`] for the check, over the box's checkouts. A repo with no checkout here
/// has no head, so its pins are never checked on this box.
#[derive(Debug, Clone)]
pub struct GitPinProbe {
    cli: Cli,
    checkouts: BTreeMap<RepoId, PinCheckout>,
}

impl GitPinProbe {
    /// A probe over `checkouts`, running `cli`.
    #[must_use]
    pub const fn new(cli: Cli, checkouts: BTreeMap<RepoId, PinCheckout>) -> Self {
        Self { cli, checkouts }
    }
}

impl PinProbe for GitPinProbe {
    fn head<'a>(&'a self, repo: RepoId) -> PinFuture<'a, Option<String>> {
        Box::pin(async move {
            let checkout = self.checkouts.get(&repo)?;
            let (path, branch) = (checkout.path.clone(), checkout.default_branch.clone());
            match git::blocking(move || git::branch_target(&path, &branch)).await {
                Ok(head) => head,
                Err(err) => {
                    tracing::debug!(%err, %repo, "the memory sweep could not read the default branch");
                    None
                }
            }
        })
    }

    fn check<'a>(
        &'a self,
        repo: RepoId,
        pinned: &'a str,
        head: &'a str,
        paths: &'a [String],
    ) -> PinFuture<'a, PinCheck> {
        Box::pin(async move {
            let Some(checkout) = self.checkouts.get(&repo) else {
                return PinCheck::Unknown;
            };
            if !is_full_hash(pinned) || !is_full_hash(head) {
                return PinCheck::Unknown;
            }
            let (path, commit) = (checkout.path.clone(), pinned.to_owned());
            match git::blocking(move || git::has_commit(&path, &commit)).await {
                Ok(true) => {}
                Ok(false) => return PinCheck::Missing,
                Err(err) => {
                    tracing::debug!(%err, %repo, "the memory sweep could not look up a pin");
                    return PinCheck::Unknown;
                }
            }
            match self
                .cli
                .changed_since(&checkout.path, pinned, head, paths)
                .await
            {
                Ok(names) if !names.paths.is_empty() || !names.unreadable.is_empty() => {
                    PinCheck::Changed
                }
                Ok(names) if names.truncated => PinCheck::Unknown,
                Ok(_) => PinCheck::Unchanged,
                Err(err) => {
                    tracing::debug!(%err, %repo, "the memory sweep could not diff a pin");
                    PinCheck::Unknown
                }
            }
        })
    }
}

/// D8: the heads a sweep found a pin unchanged at, by `(entry, version)`, so the next sweep skips
/// the diff while the default branch has not moved. An entry's new version is a new key; a sweep
/// forgets the keys of entries it no longer saw.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PinMemo(BTreeMap<(MemoryEntryId, i32), String>);

impl PinMemo {
    /// An empty memo.
    #[must_use]
    pub const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// How many pins it remembers.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether it remembers none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// One project the sweep walks, with its resolved `memory_suspect_retire_days` (D9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectSweep {
    /// The project.
    pub project: ProjectId,
    /// How long a run's entry stays suspect before the sweep retires it.
    pub retire_after: TimeDelta,
}

/// What one [`sweep_memory`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweepReport {
    /// Entries it flagged suspect.
    pub flagged: usize,
    /// Entries it retired.
    pub retired: usize,
    /// Writes that found another version: someone moved first.
    pub diverged: usize,
    /// Writes the store refused as no longer applicable (`memory_entry_not_active`,
    /// `memory_entry_trusted`, `memory_not_auto_retirable`, or an entry no longer found).
    pub refused: usize,
    /// Git diffs it ran ([`PinProbe::check`] calls).
    pub checks: usize,
}

/// D8: one freshness sweep of `projects` on box `box_id` at `now`.
///
/// Per project: the active and suspect entries, then one `requirement_versions` over every stamp.
/// [`judge`] runs on those facts with the pin [`PinVerdict::Unknown`] first; only an active entry
/// it keeps, or flags for its usage (a stale pin outranks usage, D5), whose pin names a repo is
/// checked against git, and only when `memo` has not already found it unchanged at the repo's
/// current head. A pinned commit [`PinCheck::Missing`] is stale only on the pin's own box;
/// elsewhere it is unknown (Q2). Each verdict is written compare-and-set under `box_id`; a
/// divergence, a refusal (`memory_entry_not_active`, `memory_entry_trusted`,
/// `memory_not_auto_retirable`) or an entry no longer found is counted and skipped.
///
/// `closed` is asked before each project and each entry: once it answers `true` (the box is
/// shutting down) the sweep stops and answers what it did so far.
///
/// # Errors
/// The first other store failure. It ends that project's walk only: the sweep goes on to the
/// next project and answers the error at the end.
pub async fn sweep_memory<S: htui_core::store::WorkerStore>(
    store: &S,
    projects: &[ProjectSweep],
    probe: &dyn PinProbe,
    memo: &mut PinMemo,
    box_id: BoxId,
    now: DateTime<Utc>,
    closed: &(dyn Fn() -> bool + Sync),
) -> Result<SweepReport, StoreError> {
    let mut walk = SweepWalk {
        probe,
        box_id,
        now,
        closed,
        report: SweepReport::default(),
        seen: BTreeSet::new(),
        heads: BTreeMap::new(),
    };
    let mut first_error = None;
    let mut whole = true;
    for sweep in projects {
        if closed() {
            whole = false;
            break;
        }
        match walk.project(store, sweep, memo).await {
            Ok(true) => {}
            Ok(false) => {
                whole = false;
                break;
            }
            Err(err) => {
                tracing::warn!(project = %sweep.project, %err, "the memory sweep skipped the rest of a project");
                whole = false;
                first_error.get_or_insert(err);
            }
        }
    }
    // Only a whole walk saw every entry, so only it may forget the ones it did not see.
    if whole {
        memo.0.retain(|key, _| walk.seen.contains(key));
    }
    match first_error {
        Some(err) => Err(err),
        None => Ok(walk.report),
    }
}

/// One [`sweep_memory`]'s state across its projects.
struct SweepWalk<'a> {
    probe: &'a dyn PinProbe,
    box_id: BoxId,
    now: DateTime<Utc>,
    closed: &'a (dyn Fn() -> bool + Sync),
    report: SweepReport,
    seen: BTreeSet<(MemoryEntryId, i32)>,
    heads: BTreeMap<RepoId, Option<String>>,
}

impl SweepWalk<'_> {
    /// One project's walk; `Ok(false)` when it stopped because the sweep was closed.
    async fn project<S: htui_core::store::WorkerStore>(
        &mut self,
        store: &S,
        sweep: &ProjectSweep,
        memo: &mut PinMemo,
    ) -> Result<bool, StoreError> {
        let Some(entries) = htui_core::store::WorkerStore::memory_entries(
            store,
            sweep.project,
            Some(vec![MemoryState::Active, MemoryState::Suspect]),
        )
        .await?
        else {
            return Ok(true);
        };
        let stamped: Vec<RequirementId> = entries
            .iter()
            .flat_map(|entry| entry.freshness.stamps.iter())
            .map(|stamp| stamp.requirement_id)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let current = if stamped.is_empty() {
            BTreeMap::new()
        } else {
            htui_core::store::WorkerStore::requirement_versions(store, &stamped).await?
        };
        for entry in &entries {
            if (self.closed)() {
                return Ok(false);
            }
            self.seen.insert((entry.id, entry.version));
            let mut verdict = judge(
                entry,
                &current,
                PinVerdict::Unknown,
                sweep.retire_after,
                self.now,
            );
            if matches!(verdict, Verdict::Keep | Verdict::Flag(SuspectReason::Usage))
                && entry.state == MemoryState::Active
                && let Some(pin) = &entry.freshness.pin
                && let Some(repo) = pin.repo_id
            {
                let pin_verdict = check_pin(
                    entry,
                    pin,
                    repo,
                    self.probe,
                    memo,
                    &mut self.heads,
                    self.box_id,
                    &mut self.report,
                )
                .await;
                verdict = judge(entry, &current, pin_verdict, sweep.retire_after, self.now);
            }
            write(
                store,
                entry,
                verdict,
                sweep.retire_after,
                self.box_id,
                self.now,
                &mut self.report,
            )
            .await?;
        }
        Ok(true)
    }
}

/// D7: what git says of `entry`'s `pin` on `repo`, through `memo` and the sweep's `heads`.
#[expect(
    clippy::too_many_arguments,
    reason = "the sweep's per-entry state, borrowed for one call; a struct would only rename it"
)]
async fn check_pin(
    entry: &MemoryEntry,
    pin: &MemoryPin,
    repo: RepoId,
    probe: &dyn PinProbe,
    memo: &mut PinMemo,
    heads: &mut BTreeMap<RepoId, Option<String>>,
    box_id: BoxId,
    report: &mut SweepReport,
) -> PinVerdict {
    let head = match heads.get(&repo) {
        Some(head) => head.clone(),
        None => {
            let head = probe.head(repo).await;
            heads.insert(repo, head.clone());
            head
        }
    };
    let Some(head) = head else {
        return PinVerdict::Unknown;
    };
    let key = (entry.id, entry.version);
    if memo.0.get(&key) == Some(&head) {
        return PinVerdict::Fresh;
    }
    report.checks += 1;
    match probe.check(repo, &pin.commit, &head, &pin.paths).await {
        PinCheck::Unchanged => {
            memo.0.insert(key, head);
            PinVerdict::Fresh
        }
        PinCheck::Changed => PinVerdict::Stale,
        PinCheck::Missing if pin.box_id == Some(box_id) => PinVerdict::Stale,
        PinCheck::Missing | PinCheck::Unknown => PinVerdict::Unknown,
    }
}

/// Writes `verdict` on `entry`, counting the outcome in `report`.
async fn write<S: htui_core::store::WorkerStore>(
    store: &S,
    entry: &MemoryEntry,
    verdict: Verdict,
    retire_after: TimeDelta,
    box_id: BoxId,
    now: DateTime<Utc>,
    report: &mut SweepReport,
) -> Result<(), StoreError> {
    let outcome = match verdict {
        Verdict::Keep => return Ok(()),
        Verdict::Flag(reason) => {
            htui_core::store::WorkerStore::flag_memory_suspect(
                store,
                entry.id,
                entry.version,
                reason,
                Some(box_id),
                now,
            )
            .await
        }
        Verdict::Retire => {
            htui_core::store::WorkerStore::auto_retire_memory(
                store,
                entry.id,
                entry.version,
                retire_after,
                Some(box_id),
                now,
            )
            .await
        }
    };
    match outcome {
        Ok(MemoryUpdate::Updated(_)) if verdict == Verdict::Retire => report.retired += 1,
        Ok(MemoryUpdate::Updated(_)) => report.flagged += 1,
        Ok(MemoryUpdate::Diverged { .. }) => report.diverged += 1,
        Err(StoreError::Constraint(code))
            if code == MEMORY_ENTRY_NOT_ACTIVE
                || code == MEMORY_ENTRY_TRUSTED
                || code == MEMORY_NOT_AUTO_RETIRABLE =>
        {
            report.refused += 1;
        }
        Err(StoreError::NotFound { .. }) => report.refused += 1,
        Err(err) => return Err(err),
    }
    Ok(())
}
