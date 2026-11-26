//! MOD-166 M1 D8: the memory freshness sweep's runner over `MemStore` and a scripted pin probe,
//! and D7's `Cli::changed_since` and `GitPinProbe` over real git.
//!
//! Each store case builds the demo, one repo of `htui`, and one run of `HTUI_ANA_2` claimed on the
//! fixture box with its capture step, so a case can write a run's entries (pinned on that box,
//! stamped with a requirement the item cites), a person's entries, and failed steps that showed
//! them (`finish_run` tallies the usage). Every sweep is handed its `now`, which is the fake clock.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use chrono::{DateTime, TimeDelta, TimeZone as _, Utc};
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxId, CAPTURE_KEY, CAPTURE_POSITION, CitationKind, Claim, MemoryBody, MemoryCitation,
    MemoryEntry, MemoryEntryId, MemoryEvidence, MemoryKind, MemoryPatch, MemoryState,
    MemorySubject, MemoryUpdate, NewMemoryEntry, NewMemoryPin, NewRepo, NewRun, NewRunMemory,
    NewRunStep, RepoId, RequirementPatch, RequirementUpdate, RunId, RunMemoryWrite, RunStatus,
    StepId, StepRole, StepStatus, SuspectReason,
};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{MemStore, ReadStore as _, StepFence, WriteStore as _};
use htui_orch::freshness::{
    GitPinProbe, PinCheck, PinCheckout, PinFuture, PinMemo, PinProbe, ProjectSweep, SweepReport,
    sweep_memory,
};
use htui_orch::isolate::git::{Cli, IDENTITY_ENV};
use htui_orch::skip_without_git;
use serde_json::{Value, json};
use tokio::sync::Barrier;
use uuid::Uuid;

/// The commit every pinned entry of a store case names.
const PINNED: &str = "89abcdef0123456789abcdef0123456789abcdef";

/// The default branch head a probe answers first.
const HEAD_1: &str = "1111111111111111111111111111111111111111";

/// The head after the default branch moved.
const HEAD_2: &str = "2222222222222222222222222222222222222222";

/// The retire period every case sweeps with.
const RETIRE_AFTER: TimeDelta = TimeDelta::days(30);

/// The fake clock's first reading.
fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 17, 12, 0, 0)
        .single()
        .expect("a valid instant")
}

// ---- the scripted probe -------------------------------------------------------------------------

/// One recorded check: `(repo, pinned, head, paths)`.
type Checked = (RepoId, String, String, Vec<String>);

/// A [`PinProbe`] answering one head per repo and one [`PinCheck`] for every check, recording
/// the checks; with a barrier, every check waits there first.
#[derive(Default)]
struct ScriptedProbe {
    heads: StdMutex<BTreeMap<RepoId, String>>,
    answer: StdMutex<Option<PinCheck>>,
    checks: StdMutex<Vec<Checked>>,
    heads_read: StdMutex<usize>,
    barrier: Option<Arc<Barrier>>,
    /// When set, every check raises it: a sweep closing down mid-walk.
    close_on_check: Option<Arc<AtomicBool>>,
}

impl ScriptedProbe {
    fn new(repo: RepoId, head: &str, answer: PinCheck) -> Self {
        let probe = Self::default();
        probe.set_head(repo, head);
        *probe.answer.lock().expect("the probe") = Some(answer);
        probe
    }

    fn set_head(&self, repo: RepoId, head: &str) {
        self.heads
            .lock()
            .expect("the probe")
            .insert(repo, head.to_owned());
    }

    fn checks(&self) -> Vec<Checked> {
        self.checks.lock().expect("the probe").clone()
    }
}

impl PinProbe for ScriptedProbe {
    fn head<'a>(&'a self, repo: RepoId) -> PinFuture<'a, Option<String>> {
        *self.heads_read.lock().expect("the probe") += 1;
        let head = self.heads.lock().expect("the probe").get(&repo).cloned();
        Box::pin(async move { head })
    }

    fn check<'a>(
        &'a self,
        repo: RepoId,
        pinned: &'a str,
        head: &'a str,
        paths: &'a [String],
    ) -> PinFuture<'a, PinCheck> {
        self.checks.lock().expect("the probe").push((
            repo,
            pinned.to_owned(),
            head.to_owned(),
            paths.to_vec(),
        ));
        let answer = self
            .answer
            .lock()
            .expect("the probe")
            .unwrap_or(PinCheck::Unknown);
        if let Some(close) = &self.close_on_check {
            close.store(true, Ordering::SeqCst);
        }
        let barrier = self.barrier.clone();
        Box::pin(async move {
            if let Some(barrier) = barrier {
                barrier.wait().await;
            }
            answer
        })
    }
}

// ---- the world ----------------------------------------------------------------------------------

/// The demo with one repo of `htui` and one claimed run of `HTUI_ANA_2` with its capture step.
struct World {
    store: MemStore,
    repo: RepoId,
    owner: Uuid,
    run: RunId,
    capture: StepId,
    position: i32,
}

impl World {
    async fn new() -> Self {
        let store = MemStore::demo();
        store
            .finish_run(ids::RUN_2, RunStatus::Cancelled, None, Utc::now())
            .await
            .expect("the seeded run is queued and cancellable");
        let repo = store
            .create_repo(NewRepo {
                id: RepoId::new(),
                project_id: ids::PROJECT_HTUI,
                name: "pinned".to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
                is_primary: true,
                vcs: htui_core::model::Vcs::Git,
            })
            .await
            .expect("the repo is created")
            .id;
        store
            .cite(
                ids::HTUI_ANA_2,
                ids::REQ_STO_1,
                CitationKind::Addresses,
                None,
            )
            .await
            .expect("the item cites the requirement");
        let run = store
            .create_run(demo_run(&store).await)
            .await
            .expect("the run is created")
            .id;
        let owner = Uuid::now_v7();
        assert_eq!(
            store
                .claim_run(run, ids::BOX, owner, Utc::now(), TimeDelta::minutes(5))
                .await
                .expect("the claim answers"),
            Claim::Admitted
        );
        let capture = store
            .create_step(NewRunStep {
                role: StepRole::Stage,
                node_key: Some(CAPTURE_KEY.to_owned()),
                model: Some("light".to_owned()),
                ..step_row(run, CAPTURE_POSITION)
            })
            .await
            .expect("the capture step is created")
            .id;
        Self {
            store,
            repo,
            owner,
            run,
            capture,
            position: 0,
        }
    }

    /// A run's entry `subject`, pinned on [`PINNED`] at `paths` when `Some`, stamped with the
    /// requirements `keys` names.
    async fn run_entry(&self, subject: &str, pin: Option<&[&str]>, keys: &[&str]) -> MemoryEntry {
        let scrubber = MinimalScrubber::new(Vec::<String>::new());
        let written = self
            .store
            .write_run_memory(
                StepFence::Lease(self.owner),
                self.capture,
                NewRunMemory {
                    id: MemoryEntryId::new(),
                    kind: MemoryKind::Gotcha,
                    subject: MemorySubject::new(subject, &scrubber).expect("a subject"),
                    body: MemoryBody::new("Written by a run.", &scrubber).expect("a body"),
                    evidence: MemoryEvidence {
                        citations: vec![MemoryCitation {
                            step_id: self.capture,
                            quote: "error: linker `cc` not found".to_owned(),
                        }],
                    },
                    commit: Some(PINNED.to_owned()),
                    pin: pin.map(|paths| NewMemoryPin {
                        repo_id: self.repo,
                        commit: PINNED.to_owned(),
                        paths: paths.iter().map(|path| (*path).to_owned()).collect(),
                    }),
                    requirements: keys.iter().map(|key| (*key).to_owned()).collect(),
                    carry_stamps: Vec::new(),
                    supersedes: None,
                },
            )
            .await
            .expect("the capture write answers");
        match written {
            RunMemoryWrite::Created(entry) => entry,
            other => panic!("expected Created, got {other:?}"),
        }
    }

    /// A person's entry `subject`.
    async fn person_entry(&self, subject: &str) -> MemoryEntry {
        let scrubber = MinimalScrubber::new(Vec::<String>::new());
        self.store
            .create_memory_entry(
                ids::PROJECT_HTUI,
                NewMemoryEntry {
                    id: MemoryEntryId::new(),
                    kind: MemoryKind::Fact,
                    subject: MemorySubject::new(subject, &scrubber).expect("a subject"),
                    body: MemoryBody::new("Written by a person.", &scrubber).expect("a body"),
                    created_by: ids::USER,
                    box_id: Some(ids::BOX),
                },
            )
            .await
            .expect("the entry is created")
    }

    /// Five steps whose prompts showed `entries`, each ending `failed`, then the run's end, which
    /// tallies them: every entry is demoted. No entry of the run can be written after it.
    async fn demote_and_finish(&mut self, entries: &[&MemoryEntry]) {
        let shown: Vec<Value> = entries
            .iter()
            .map(|entry| json!({ "id": entry.id.to_string(), "version": entry.version }))
            .collect();
        let trim = json!({ "v": 7, "sections": [], "memory": { "shown": shown, "total": 3 } });
        for _ in 0..5 {
            self.position += 1;
            let step = self
                .store
                .create_step(step_row(self.run, self.position))
                .await
                .expect("the step is created")
                .id;
            self.store
                .set_step_prompt(StepFence::Lease(self.owner), step, "sha256:shown", &trim)
                .await
                .expect("the prompt is recorded");
            for (from, to) in [
                (StepStatus::Pending, StepStatus::Running),
                (StepStatus::Running, StepStatus::Failed),
            ] {
                assert!(
                    self.store
                        .transition_step(step, from, to, Utc::now())
                        .await
                        .expect("the move answers")
                );
            }
        }
        self.finish().await;
    }

    /// The run's end.
    async fn finish(&self) {
        self.store
            .finish_run(self.run, RunStatus::Done, None, Utc::now())
            .await
            .expect("the run finishes");
    }

    /// One sweep of `htui` on `box_id` at `now`.
    async fn sweep(
        &self,
        probe: &dyn PinProbe,
        memo: &mut PinMemo,
        box_id: BoxId,
        now: DateTime<Utc>,
    ) -> SweepReport {
        sweep_memory(&self.store, &projects(), probe, memo, box_id, now, &|| {
            false
        })
        .await
        .expect("MemStore never fails the sweep")
    }

    /// `entry` as the store holds it now.
    async fn head(&self, entry: &MemoryEntry) -> MemoryEntry {
        self.store
            .memory_entries(ids::PROJECT_HTUI, None)
            .await
            .expect("MemStore never fails a read")
            .expect("MemStore keeps memory")
            .into_iter()
            .find(|row| row.id == entry.id)
            .expect("the entry is listed")
    }

    /// `entry`'s state and suspicion reason now.
    async fn state(&self, entry: &MemoryEntry) -> (MemoryState, Option<SuspectReason>) {
        let head = self.head(entry).await;
        (head.state, head.freshness.suspect.map(|s| s.reason))
    }

    /// `entry`'s newest revision as `(reason, author, box)`.
    async fn newest_revision(
        &self,
        entry: &MemoryEntry,
    ) -> (String, Option<htui_core::model::UserId>, Option<BoxId>) {
        let revision = self
            .store
            .memory_revisions(entry.id)
            .await
            .expect("MemStore never fails a read")
            .expect("MemStore keeps revisions")
            .pop()
            .expect("an entry has a revision");
        (revision.reason, revision.author_id, revision.box_id)
    }

    /// The sweep's flag of `entry` at `at`, written directly.
    async fn flag(&self, entry: &MemoryEntry, at: DateTime<Utc>) -> MemoryEntry {
        match self
            .store
            .flag_memory_suspect(
                entry.id,
                entry.version,
                SuspectReason::Pin,
                Some(ids::BOX),
                at,
            )
            .await
            .expect("the flag answers")
        {
            MemoryUpdate::Updated(row) => row,
            other => panic!("expected Updated, got {other:?}"),
        }
    }
}

/// The run request [`World::new`] completes: `RUN_1`'s snapshot, on the fixture box.
async fn demo_run(store: &MemStore) -> NewRun {
    let snapshot = store
        .run(ids::RUN_1)
        .await
        .expect("MemStore never fails a read")
        .and_then(|run| run.graph_snapshot)
        .expect("RUN_1 carries a snapshot");
    NewRun {
        id: RunId::new(),
        project_id: ids::PROJECT_HTUI,
        item_id: ids::HTUI_ANA_2,
        mode: htui_core::model::RunMode::Manual,
        target_box_id: ids::BOX,
        executing_box_id: None,
        started_by: ids::USER,
        graph_snapshot: serde_json::from_value(snapshot).expect("RUN_1's snapshot decodes"),
        repo_scope: Vec::new(),
        queued_at: Utc::now(),
        batch_id: None,
        workspace_id: None,
        target: None,
        parent_run_id: None,
        parent_step_id: None,
    }
}

/// An ordinary step of `run` at `position`.
fn step_row(run: RunId, position: i32) -> NewRunStep {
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
    }
}

/// The one project every case sweeps.
fn projects() -> Vec<ProjectSweep> {
    vec![ProjectSweep {
        project: ids::PROJECT_HTUI,
        retire_after: RETIRE_AFTER,
    }]
}

/// A probe that answers no head: no checkout here.
fn no_checkout() -> ScriptedProbe {
    ScriptedProbe::default()
}

// ---- the sweep ----------------------------------------------------------------------------------

/// D5, D8: a stamp whose requirement moved on flags `Requirement`, without git, with a revision
/// that names no author on the sweeping box; a stamp still current keeps its entry.
#[tokio::test]
async fn a_moved_requirement_flags_its_stamped_entry() {
    let world = World::new().await;
    let requirement = world
        .store
        .requirement(ids::REQ_STO_1)
        .await
        .expect("a read")
        .expect("the requirement exists");
    let stamped = world.run_entry("Stamped", None, &[&requirement.key]).await;
    let plain = world.run_entry("Plain", None, &[]).await;
    assert_eq!(stamped.freshness.stamps.len(), 1, "the capture stamps it");
    world.finish().await;
    let probe = no_checkout();
    let mut memo = PinMemo::new();

    let report = world.sweep(&probe, &mut memo, ids::BOX, t0()).await;
    assert_eq!(report, SweepReport::default(), "nothing moved yet");

    let amended = world
        .store
        .amend_requirement(
            ids::REQ_STO_1,
            requirement.version,
            RequirementPatch {
                body: Some("A new body.".to_owned()),
                rationale: None,
                priority: None,
                author_id: ids::USER,
                box_id: Some(ids::BOX),
                reason: "amended".to_owned(),
            },
            ids::HTUI_FEAT_3,
        )
        .await
        .expect("the amend answers");
    assert!(matches!(amended, RequirementUpdate::Updated(_)));

    let report = world.sweep(&probe, &mut memo, ids::BOX, t0()).await;
    assert_eq!(
        report,
        SweepReport {
            flagged: 1,
            ..SweepReport::default()
        }
    );
    assert_eq!(
        world.state(&stamped).await,
        (MemoryState::Suspect, Some(SuspectReason::Requirement))
    );
    assert_eq!(world.state(&plain).await, (MemoryState::Active, None));
    assert_eq!(
        world.newest_revision(&stamped).await,
        ("suspect_requirement".to_owned(), None, Some(ids::BOX)),
        "the sweep's revision has no author"
    );
    assert_eq!(
        world
            .head(&stamped)
            .await
            .freshness
            .suspect
            .map(|s| s.since),
        Some(t0())
    );
    assert!(probe.checks().is_empty(), "no git for an unpinned entry");
}

/// D7, D8: a pin whose paths changed on the default branch flags `Pin`; the probe is asked with
/// the pin's commit and paths against the repo's head. An unchanged pin keeps its entry.
#[tokio::test]
async fn a_changed_pin_flags_and_an_unchanged_one_keeps() {
    let world = World::new().await;
    let changed = world.run_entry("Changed", Some(&["src/a.rs"]), &[]).await;
    world.finish().await;
    assert!(changed.freshness.pin.is_some(), "the capture pins it");

    let unchanged = ScriptedProbe::new(world.repo, HEAD_1, PinCheck::Unchanged);
    let report = world
        .sweep(&unchanged, &mut PinMemo::new(), ids::BOX, t0())
        .await;
    assert_eq!((report.flagged, report.checks), (0, 1));
    assert_eq!(world.state(&changed).await, (MemoryState::Active, None));
    assert_eq!(
        unchanged.checks(),
        [(
            world.repo,
            PINNED.to_owned(),
            HEAD_1.to_owned(),
            vec!["src/a.rs".to_owned()]
        )]
    );

    let moved = ScriptedProbe::new(world.repo, HEAD_2, PinCheck::Changed);
    let report = world
        .sweep(&moved, &mut PinMemo::new(), ids::BOX, t0())
        .await;
    assert_eq!((report.flagged, report.checks), (1, 1));
    assert_eq!(
        world.state(&changed).await,
        (MemoryState::Suspect, Some(SuspectReason::Pin))
    );
    assert_eq!(
        world.newest_revision(&changed).await,
        ("suspect_pin".to_owned(), None, Some(ids::BOX))
    );
}

/// D7: a pin whose repo has no checkout here is never checked, and its entry is kept; an
/// `Unknown` check keeps it too.
#[tokio::test]
async fn a_pin_with_no_checkout_or_an_unknown_check_keeps() {
    let world = World::new().await;
    let pinned = world.run_entry("Pinned", Some(&["src/a.rs"]), &[]).await;
    world.finish().await;

    let probe = no_checkout();
    let report = world
        .sweep(&probe, &mut PinMemo::new(), ids::BOX, t0())
        .await;
    assert_eq!(report, SweepReport::default());
    assert!(probe.checks().is_empty());

    let unknown = ScriptedProbe::new(world.repo, HEAD_1, PinCheck::Unknown);
    let report = world
        .sweep(&unknown, &mut PinMemo::new(), ids::BOX, t0())
        .await;
    assert_eq!((report.flagged, report.checks), (0, 1));
    assert_eq!(world.state(&pinned).await, (MemoryState::Active, None));
}

/// D5: a person's entry whose prompts failed too often is flagged `Usage`, and stays suspect past
/// any retire period; a trusted run entry is exempt from demotion.
#[tokio::test]
async fn a_demoted_person_entry_is_flagged_and_never_retired() {
    let mut world = World::new().await;
    let person = world.person_entry("Person").await;
    let trusted = world.run_entry("Trusted", None, &[]).await;
    let trusted = match world
        .store
        .set_memory_trusted(trusted.id, trusted.version, true, ids::USER, None)
        .await
        .expect("the trust answers")
    {
        MemoryUpdate::Updated(row) => row,
        other => panic!("expected Updated, got {other:?}"),
    };
    world.demote_and_finish(&[&person, &trusted]).await;
    assert_eq!(world.head(&person).await.usage.failed, 5, "the run tallied");
    let probe = no_checkout();
    let mut memo = PinMemo::new();

    let report = world.sweep(&probe, &mut memo, ids::BOX, t0()).await;
    assert_eq!(report.flagged, 1);
    assert_eq!(
        world.state(&person).await,
        (MemoryState::Suspect, Some(SuspectReason::Usage))
    );
    assert_eq!(world.state(&trusted).await, (MemoryState::Active, None));

    let late = t0() + RETIRE_AFTER * 12;
    let report = world.sweep(&probe, &mut memo, ids::BOX, late).await;
    assert_eq!(
        report,
        SweepReport::default(),
        "a person's entry never retires"
    );
    assert_eq!(
        world.state(&person).await,
        (MemoryState::Suspect, Some(SuspectReason::Usage))
    );
}

/// D5: a run's suspect entry retires once it has been suspect for the whole period on the fake
/// clock, not a second before, with an `auto_retired` revision that names no author.
#[tokio::test]
async fn a_suspect_run_entry_retires_after_the_period() {
    let world = World::new().await;
    let entry = world.run_entry("Doubted", None, &[]).await;
    world.finish().await;
    world.flag(&entry, t0()).await;
    let probe = no_checkout();
    let mut memo = PinMemo::new();

    let early = t0() + RETIRE_AFTER - TimeDelta::seconds(1);
    let report = world.sweep(&probe, &mut memo, ids::BOX, early).await;
    assert_eq!(report, SweepReport::default());
    assert_eq!(world.state(&entry).await.0, MemoryState::Suspect);

    let report = world
        .sweep(&probe, &mut memo, ids::BOX, t0() + RETIRE_AFTER)
        .await;
    assert_eq!(
        report,
        SweepReport {
            retired: 1,
            ..SweepReport::default()
        }
    );
    assert_eq!(world.state(&entry).await.0, MemoryState::Retired);
    assert_eq!(
        world.newest_revision(&entry).await,
        ("auto_retired".to_owned(), None, Some(ids::BOX))
    );
}

/// D3, D5, Q4: a trusted run entry and one a person amended are still flagged on their pin, but
/// never retired.
#[tokio::test]
async fn trusted_and_person_touched_run_entries_are_flagged_but_survive() {
    let world = World::new().await;
    let trusted = world.run_entry("Trusted", Some(&["src/a.rs"]), &[]).await;
    let touched = world.run_entry("Touched", Some(&["src/b.rs"]), &[]).await;
    world.finish().await;
    world
        .store
        .set_memory_trusted(trusted.id, trusted.version, true, ids::USER, None)
        .await
        .expect("the trust answers");
    let scrubber = MinimalScrubber::new(Vec::<String>::new());
    world
        .store
        .amend_memory_entry(
            touched.id,
            touched.version,
            MemoryPatch {
                kind: None,
                subject: None,
                body: Some(MemoryBody::new("Amended.", &scrubber).expect("a body")),
                author_id: ids::USER,
                box_id: Some(ids::BOX),
            },
        )
        .await
        .expect("the amend answers");
    let probe = ScriptedProbe::new(world.repo, HEAD_1, PinCheck::Changed);
    let mut memo = PinMemo::new();

    let report = world.sweep(&probe, &mut memo, ids::BOX, t0()).await;
    assert_eq!(report.flagged, 2, "trust exempts from demotion only");
    for entry in [&trusted, &touched] {
        assert_eq!(
            world.state(entry).await,
            (MemoryState::Suspect, Some(SuspectReason::Pin))
        );
    }

    let report = world
        .sweep(&probe, &mut memo, ids::BOX, t0() + RETIRE_AFTER * 12)
        .await;
    assert_eq!(report, SweepReport::default(), "neither is retirable");
    for entry in [&trusted, &touched] {
        assert_eq!(world.state(entry).await.0, MemoryState::Suspect);
    }
}

/// D8: two sweeps that read the same version write once; the second diverges, is counted and
/// skipped, and the sweep goes on.
#[tokio::test]
async fn two_sweeps_at_once_diverge_harmlessly() {
    let world = World::new().await;
    let entry = world.run_entry("Raced", Some(&["src/a.rs"]), &[]).await;
    world.finish().await;
    let probe = ScriptedProbe {
        barrier: Some(Arc::new(Barrier::new(2))),
        ..ScriptedProbe::new(world.repo, HEAD_1, PinCheck::Changed)
    };
    let (mut first, mut second) = (PinMemo::new(), PinMemo::new());

    let (a, b) = tokio::join!(
        world.sweep(&probe, &mut first, ids::BOX, t0()),
        world.sweep(&probe, &mut second, ids::BOX, t0()),
    );

    let mut outcomes = [(a.flagged, a.diverged), (b.flagged, b.diverged)];
    outcomes.sort_unstable();
    assert_eq!(outcomes, [(0, 1), (1, 0)], "{a:?} {b:?}");
    assert_eq!(world.head(&entry).await.version, entry.version + 1);
    let revisions = world
        .store
        .memory_revisions(entry.id)
        .await
        .expect("a read")
        .expect("kept");
    assert_eq!(
        revisions
            .iter()
            .filter(|revision| revision.reason == "suspect_pin")
            .count(),
        1,
        "one flag landed"
    );
}

/// D8: the memo skips the diff while the default branch head is the one a sweep found the pin
/// unchanged at; a moved head checks again.
#[tokio::test]
async fn the_memo_skips_git_while_the_head_is_unchanged() {
    let world = World::new().await;
    let entry = world
        .run_entry("Remembered", Some(&["src/a.rs"]), &[])
        .await;
    world.finish().await;
    let probe = ScriptedProbe::new(world.repo, HEAD_1, PinCheck::Unchanged);
    let mut memo = PinMemo::new();

    world.sweep(&probe, &mut memo, ids::BOX, t0()).await;
    assert_eq!(memo.len(), 1);
    let report = world.sweep(&probe, &mut memo, ids::BOX, t0()).await;
    assert_eq!(report.checks, 0, "the same head is not diffed again");
    assert_eq!(probe.checks().len(), 1);
    assert_eq!(
        *probe.heads_read.lock().expect("the probe"),
        2,
        "the head is read each sweep"
    );

    probe.set_head(world.repo, HEAD_2);
    let report = world.sweep(&probe, &mut memo, ids::BOX, t0()).await;
    assert_eq!(report.checks, 1, "a moved head is diffed");
    assert_eq!(probe.checks()[1].2, HEAD_2);
    assert_eq!(world.state(&entry).await, (MemoryState::Active, None));

    world.flag(&world.head(&entry).await, t0()).await;
    world.sweep(&probe, &mut memo, ids::BOX, t0()).await;
    assert!(
        memo.is_empty(),
        "an entry no longer at that version is forgotten"
    );
}

/// D7, Q2: a pinned commit missing from the clone is stale only on the box that pinned it;
/// another box keeps the entry.
#[tokio::test]
async fn a_missing_commit_flags_only_on_the_pins_box() {
    let world = World::new().await;
    let entry = world.run_entry("Missing", Some(&["src/a.rs"]), &[]).await;
    world.finish().await;
    assert_eq!(
        entry.freshness.pin.as_ref().and_then(|pin| pin.box_id),
        Some(ids::BOX),
        "the capture stamps the run's box"
    );
    let probe = ScriptedProbe::new(world.repo, HEAD_1, PinCheck::Missing);

    let elsewhere = world
        .sweep(&probe, &mut PinMemo::new(), BoxId::new(), t0())
        .await;
    assert_eq!((elsewhere.flagged, elsewhere.checks), (0, 1));
    assert_eq!(world.state(&entry).await, (MemoryState::Active, None));

    let here = world
        .sweep(&probe, &mut PinMemo::new(), ids::BOX, t0())
        .await;
    assert_eq!(here.flagged, 1);
    assert_eq!(
        world.state(&entry).await,
        (MemoryState::Suspect, Some(SuspectReason::Pin))
    );
}

/// D5 precedence (F2, review L1): an entry the database facts would flag for its usage is still
/// checked against git, so a stale pin is recorded as `Pin`, which outranks `Usage`.
#[tokio::test]
async fn a_demoted_entry_with_a_stale_pin_is_flagged_for_its_pin() {
    let mut world = World::new().await;
    let entry = world.run_entry("Demoted", Some(&["src/a.rs"]), &[]).await;
    world.demote_and_finish(&[&entry]).await;
    assert_eq!(world.head(&entry).await.usage.failed, 5, "the run tallied");
    let probe = ScriptedProbe::new(world.repo, HEAD_1, PinCheck::Changed);

    let report = world
        .sweep(&probe, &mut PinMemo::new(), ids::BOX, t0())
        .await;
    assert_eq!((report.flagged, report.checks), (1, 1));
    assert_eq!(
        world.state(&entry).await,
        (MemoryState::Suspect, Some(SuspectReason::Pin))
    );
}

/// F2 (review L6): a store error in one project does not end the sweep: the next project is
/// still walked, and the first error is answered at the end. (`htui` is listed twice, and the
/// sweep runs on a box the store does not hold, so each pass's write fails.)
#[tokio::test]
async fn a_store_error_in_one_project_still_sweeps_the_next() {
    let world = World::new().await;
    world.run_entry("Changed", Some(&["src/a.rs"]), &[]).await;
    world.finish().await;
    let probe = ScriptedProbe::new(world.repo, HEAD_1, PinCheck::Changed);
    let twice = [projects(), projects()].concat();

    let swept = sweep_memory(
        &world.store,
        &twice,
        &probe,
        &mut PinMemo::new(),
        BoxId::new(),
        t0(),
        &|| false,
    )
    .await;
    assert!(
        matches!(&swept, Err(htui_core::store::StoreError::Constraint(_))),
        "{swept:?}"
    );
    assert_eq!(probe.checks().len(), 2, "the second pass still ran");
}

/// F2 (review L5): a sweep whose walks are closed stops between projects and between entries:
/// closed before it starts, it reads and writes nothing; closed during its first entry, it
/// writes that one and stops.
#[tokio::test]
async fn a_closed_sweep_stops_early() {
    let world = World::new().await;
    let first = world.run_entry("First", Some(&["src/a.rs"]), &[]).await;
    let second = world.run_entry("Second", Some(&["src/b.rs"]), &[]).await;
    world.finish().await;
    let probe = ScriptedProbe::new(world.repo, HEAD_1, PinCheck::Changed);

    let report = sweep_memory(
        &world.store,
        &projects(),
        &probe,
        &mut PinMemo::new(),
        ids::BOX,
        t0(),
        &|| true,
    )
    .await
    .expect("MemStore never fails the sweep");
    assert_eq!(report, SweepReport::default());
    assert!(probe.checks().is_empty(), "nothing was read");

    let close = Arc::new(AtomicBool::new(false));
    let closing = ScriptedProbe {
        close_on_check: Some(Arc::clone(&close)),
        ..ScriptedProbe::new(world.repo, HEAD_1, PinCheck::Changed)
    };
    let report = sweep_memory(
        &world.store,
        &projects(),
        &closing,
        &mut PinMemo::new(),
        ids::BOX,
        t0(),
        &|| close.load(Ordering::SeqCst),
    )
    .await
    .expect("MemStore never fails the sweep");
    assert_eq!((report.flagged, report.checks), (1, 1), "{report:?}");
    let states = [world.state(&first).await.0, world.state(&second).await.0];
    assert!(
        states.contains(&MemoryState::Suspect) && states.contains(&MemoryState::Active),
        "one written, one left: {states:?}"
    );
}

// ---- real git -----------------------------------------------------------------------------------

/// `git <args>` in `repo` under htui's identity, failing the case on a non-zero exit; stdout,
/// trimmed.
async fn git_ok(git: &Cli, repo: &Path, args: &[&str]) -> String {
    let argv: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let exited = git
        .run("oracle", repo, &argv, &IDENTITY_ENV)
        .await
        .expect("git runs");
    assert!(exited.ok(), "git {args:?} failed: {}", exited.stderr);
    exited.stdout.trim().to_owned()
}

/// Writes `name` in `repo` and commits everything; the new `HEAD`.
async fn commit(git: &Cli, repo: &Path, name: &str, body: &str) -> String {
    let path = repo.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("the directory");
    }
    std::fs::write(&path, body).expect("the file");
    git_ok(git, repo, &["add", "--all"]).await;
    git_ok(git, repo, &["commit", "--quiet", "-m", name]).await;
    git_ok(git, repo, &["rev-parse", "HEAD"]).await
}

/// A repository on `main` with `a.txt` and `b.txt`; its first commit.
async fn repo_on_main(git: &Cli, repo: &Path) -> String {
    std::fs::create_dir_all(repo).expect("the repo dir");
    git_ok(git, repo, &["init", "--quiet", "--initial-branch=main"]).await;
    std::fs::write(repo.join("b.txt"), "b\n").expect("b");
    commit(git, repo, "a.txt", "a\n").await
}

/// The paths `changed_since` reports.
async fn changed(git: &Cli, repo: &Path, pinned: &str, head: &str, paths: &[&str]) -> Vec<String> {
    let paths: Vec<String> = paths.iter().map(|path| (*path).to_owned()).collect();
    git.changed_since(repo, pinned, head, &paths)
        .await
        .expect("the diff runs")
        .paths
}

/// D7, Q3: three-dot. A pin on an unmerged run branch is not flagged by the run's own work;
/// after a `--no-ff` merge the pin is an ancestor and only a later edit on `main` of a pinned
/// path is reported; an edit of another path is not.
#[tokio::test]
async fn changed_since_is_three_dot_over_the_pinned_paths() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let tmp = tempfile::tempdir().expect("a temp dir");
    let repo = tmp.path().join("repo");
    repo_on_main(&git, &repo).await;
    git_ok(&git, &repo, &["checkout", "--quiet", "-b", "run"]).await;
    let pin = commit(&git, &repo, "a.txt", "a by the run\n").await;
    git_ok(&git, &repo, &["checkout", "--quiet", "main"]).await;
    let main = git_ok(&git, &repo, &["rev-parse", "main"]).await;

    assert!(
        changed(&git, &repo, &pin, &main, &["a.txt"])
            .await
            .is_empty(),
        "the run's own edit is not the default branch's"
    );

    git_ok(
        &git,
        &repo,
        &["merge", "--quiet", "--no-ff", "-m", "merge run", "run"],
    )
    .await;
    let merged = git_ok(&git, &repo, &["rev-parse", "main"]).await;
    assert!(
        changed(&git, &repo, &pin, &merged, &["a.txt", "b.txt"])
            .await
            .is_empty(),
        "the merge brought the pin's own tree"
    );

    let other = commit(&git, &repo, "b.txt", "b on main\n").await;
    assert!(
        changed(&git, &repo, &pin, &other, &["a.txt"])
            .await
            .is_empty()
    );
    let edited = commit(&git, &repo, "a.txt", "a on main\n").await;
    assert_eq!(
        changed(&git, &repo, &pin, &edited, &["a.txt"]).await,
        ["a.txt"]
    );
    assert_eq!(
        changed(&git, &repo, &pin, &edited, &["b.txt", "a.txt", "c.txt"]).await,
        ["a.txt", "b.txt"]
    );
    assert!(
        changed(&git, &repo, &pin, &edited, &[]).await.is_empty(),
        "no path asks nothing"
    );
}

/// D7: the paths are literal, never patterns.
#[tokio::test]
async fn changed_since_reads_paths_literally() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let tmp = tempfile::tempdir().expect("a temp dir");
    let repo = tmp.path().join("repo");
    let pin = repo_on_main(&git, &repo).await;
    let head = commit(&git, &repo, "a.txt", "a moved\n").await;

    assert!(
        changed(&git, &repo, &pin, &head, &["*.txt"])
            .await
            .is_empty()
    );
    assert_eq!(
        changed(&git, &repo, &pin, &head, &["a.txt"]).await,
        ["a.txt"]
    );
}

/// D7: `GitPinProbe` over a real checkout: the head is the local default branch, a changed pin is
/// `Changed`, an unchanged one `Unchanged`, a commit the clone lacks `Missing`, a non-hex pin
/// `Unknown`, and a repo with no checkout here has no head.
#[tokio::test]
async fn the_git_probe_reads_the_local_default_branch() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let tmp = tempfile::tempdir().expect("a temp dir");
    let path = tmp.path().join("repo");
    let pin = repo_on_main(&git, &path).await;
    let head = commit(&git, &path, "a.txt", "a moved\n").await;
    let repo = RepoId::new();
    let probe = GitPinProbe::new(
        git.clone(),
        BTreeMap::from([(
            repo,
            PinCheckout {
                path: path.clone(),
                default_branch: "main".to_owned(),
            },
        )]),
    );
    let paths = |names: &[&str]| -> Vec<String> { names.iter().map(|n| (*n).to_owned()).collect() };

    assert_eq!(probe.head(repo).await.as_deref(), Some(head.as_str()));
    assert_eq!(probe.head(RepoId::new()).await, None);
    assert_eq!(
        probe.check(repo, &pin, &head, &paths(&["a.txt"])).await,
        PinCheck::Changed
    );
    assert_eq!(
        probe.check(repo, &pin, &head, &paths(&["b.txt"])).await,
        PinCheck::Unchanged
    );
    assert_eq!(
        probe.check(repo, PINNED, &head, &paths(&["a.txt"])).await,
        PinCheck::Missing
    );
    assert_eq!(
        probe
            .check(repo, "not-a-hash", &head, &paths(&["a.txt"]))
            .await,
        PinCheck::Unknown
    );
}
