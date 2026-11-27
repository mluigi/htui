//! MOD-166 M1: showings, trusted, revalidate verbs, run memory supersede and refusals.

use super::*;

/// MOD-166 M3 D2: a run of `HTUI_ANA_2` queued at `queued_at`, its steps at positions 0.. with
/// the prompt records and end statuses `steps` names (claimed by a fresh owner when there are
/// any), finished `to`.
pub(super) async fn showing_run<S: WriteStore>(
    case: &str,
    store: &S,
    queued_at: DateTime<Utc>,
    steps: &[(Option<Value>, StepStatus)],
    to: RunStatus,
) -> RunId {
    showing_run_of(case, store, ids::HTUI_ANA_2, queued_at, steps, to).await
}

/// [`showing_run`] for a run of `item`, in `item`'s project (MOD-166 M3 R1a L5).
pub(super) async fn showing_run_of<S: WriteStore>(
    case: &str,
    store: &S,
    item: ItemId,
    queued_at: DateTime<Utc>,
    steps: &[(Option<Value>, StepStatus)],
    to: RunStatus,
) -> RunId {
    let project = store
        .item(item)
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: the fixture item exists"))
        .project_id;
    let run = store
        .create_run(NewRun {
            queued_at,
            ..new_run(project, item, Vec::new())
        })
        .await
        .expect(case)
        .id;
    if !steps.is_empty() {
        let owner = Uuid::now_v7();
        assert_eq!(
            store
                .claim_run(run, ids::BOX, owner, seam_clock(), LEASE)
                .await
                .expect(case),
            Claim::Admitted,
            "{case}: the run is claimed"
        );
        for (position, (trim, status)) in (0..).zip(steps) {
            shown_step(
                case,
                store,
                owner,
                run,
                position,
                trim.as_ref(),
                Some(*status),
            )
            .await;
        }
    }
    store
        .finish_run(
            run,
            to,
            (to == RunStatus::Failed).then_some("failed"),
            seam_clock(),
        )
        .await
        .expect(case);
    run
}

/// The run ids of an entry's showings, in the order the store answered.
pub(super) async fn showing_runs<S: WriteStore>(
    case: &str,
    store: &S,
    id: MemoryEntryId,
) -> Vec<RunId> {
    store
        .memory_showings(id)
        .await
        .expect(case)
        .into_iter()
        .map(|row| row.run_id)
        .collect()
}

/// MOD-166 M3 D2: an entry's showings are the runs one of whose steps' prompt records lists it,
/// one row per run, newest first, with how many of the run's steps showed it and how many of
/// those failed. A step listing it twice counts once; a `shown` that is not an array, a step
/// with no record and another entry's id count nothing; an unknown entry answers nothing. A run
/// with no item (a chat) answers no item; another project's run that lists the entry is not
/// counted; two runs queued at the same instant answer in `id DESC` order (R1a L5).
pub(super) async fn memory_showings_list_the_runs_that_showed_an_entry<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_showings_list_the_runs_that_showed_an_entry";
    let entry = memory_create(CASE, store, ids::PROJECT_HTUI, "Shown", "Shown in prompts.").await;
    let other = memory_create(CASE, store, ids::PROJECT_HTUI, "Other", "Shown elsewhere.").await;
    assert_eq!(
        store
            .memory_showings(MemoryEntryId::new())
            .await
            .expect(CASE),
        Vec::new(),
        "{CASE}: an unknown entry answers nothing"
    );
    assert_eq!(
        store.memory_showings(entry.id).await.expect(CASE),
        Vec::new(),
        "{CASE}: no prompt showed it yet"
    );

    let base = seam_clock() - TimeDelta::hours(1);
    let both = trim_showing(&[
        shown_row(entry.id),
        shown_row(other.id),
        shown_row(entry.id),
    ]);
    let not_an_array = json!({ "v": 7, "memory": { "shown": shown_row(entry.id) } });
    let older = showing_run(
        CASE,
        store,
        base,
        &[
            (Some(both), StepStatus::Done),
            (
                Some(trim_showing(&[shown_row(entry.id)])),
                StepStatus::Failed,
            ),
            (Some(trim_showing(&[shown_row(other.id)])), StepStatus::Done),
            (Some(not_an_array), StepStatus::Failed),
            (None, StepStatus::Failed),
        ],
        RunStatus::Done,
    )
    .await;
    let newer = showing_run(
        CASE,
        store,
        base + TimeDelta::minutes(1),
        &[(Some(trim_showing(&[shown_row(entry.id)])), StepStatus::Done)],
        RunStatus::Failed,
    )
    .await;
    let newest = showing_run(
        CASE,
        store,
        base + TimeDelta::minutes(2),
        &[(
            Some(trim_showing(&[shown_row(other.id)])),
            StepStatus::Failed,
        )],
        RunStatus::Done,
    )
    .await;

    let item_key = store
        .item(ids::HTUI_ANA_2)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the fixture item exists"))
        .key;
    let row = |run_id, status, queued_at, steps, failed| MemoryShowing {
        run_id,
        item_id: Some(ids::HTUI_ANA_2),
        item_key: Some(item_key.clone()),
        status,
        queued_at,
        steps,
        failed,
    };
    assert_eq!(
        store.memory_showings(entry.id).await.expect(CASE),
        vec![
            row(newer, RunStatus::Failed, base + TimeDelta::minutes(1), 1, 0),
            row(older, RunStatus::Done, base, 2, 1),
        ],
        "{CASE}: the two runs that showed it, newest first, with their steps and failures"
    );

    // Another project's run whose step lists the entry: not the entry's project's, not counted.
    let shown_once = || Some(trim_showing(&[shown_row(entry.id)]));
    showing_run_of(
        CASE,
        store,
        ids::AGY_ANA_1,
        base + TimeDelta::minutes(3),
        &[(shown_once(), StepStatus::Done)],
        RunStatus::Done,
    )
    .await;
    // A chat: a run with no item.
    let chat = ChatRunSpec {
        started_at: base + TimeDelta::minutes(4),
        ..ChatRunSpec::mint(
            ids::PROJECT_HTUI,
            ids::BOX,
            ids::USER,
            Some(ids::AGENT_CLAUDE),
            None,
        )
    };
    store.start_chat_run(&chat).await.expect(CASE);
    store
        .set_step_prompt(
            StepFence::Unleased,
            chat.step_id,
            "sha256:shown",
            &trim_showing(&[shown_row(entry.id)]),
        )
        .await
        .expect(CASE);
    store
        .finish_chat_run(chat.run_id, chat.step_id, RunStatus::Done, seam_clock())
        .await
        .expect(CASE);
    // Two runs queued at the same instant: `id DESC` breaks the tie, in both stores.
    let tied_at = base + TimeDelta::minutes(5);
    let mut tied = Vec::new();
    for _ in 0..2 {
        tied.push(
            showing_run(
                CASE,
                store,
                tied_at,
                &[(shown_once(), StepStatus::Done)],
                RunStatus::Done,
            )
            .await,
        );
    }
    tied.sort_by(|a, b| b.cmp(a));
    assert_eq!(
        store.memory_showings(entry.id).await.expect(CASE),
        vec![
            row(tied[0], RunStatus::Done, tied_at, 1, 0),
            row(tied[1], RunStatus::Done, tied_at, 1, 0),
            MemoryShowing {
                run_id: chat.run_id,
                item_id: None,
                item_key: None,
                status: RunStatus::Done,
                queued_at: base + TimeDelta::minutes(4),
                steps: 1,
                failed: 0,
            },
            row(newer, RunStatus::Failed, base + TimeDelta::minutes(1), 1, 0),
            row(older, RunStatus::Done, base, 2, 1),
        ],
        "{CASE}: the tie by id, newest first; the chat with no item; the other project's run left \
         out"
    );
    assert_eq!(
        store.memory_showings(other.id).await.expect(CASE),
        vec![
            row(newest, RunStatus::Done, base + TimeDelta::minutes(2), 1, 1),
            row(older, RunStatus::Done, base, 2, 0),
        ],
        "{CASE}: the other entry's runs are its own"
    );
}

/// MOD-166 M3 D2: at most ten rows, the newest; and only the project's newest two hundred runs
/// are looked through, so a run that showed the entry stops counting once two hundred newer runs
/// stand in front of it.
pub(super) async fn memory_showings_stop_at_ten_rows_and_two_hundred_runs<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "memory_showings_stop_at_ten_rows_and_two_hundred_runs";
    let entry = memory_create(CASE, store, ids::PROJECT_HTUI, "Shown", "Shown in prompts.").await;
    let trim = trim_showing(&[shown_row(entry.id)]);
    let base = seam_clock() - TimeDelta::days(1);
    // The counts below hold only if every run of the project the case did not write is older
    // than the case's first run, so none stands in the newest two hundred.
    let fixture_newest = crate::fixtures::demo_data()
        .runs
        .into_iter()
        .filter(|run| run.project_id == ids::PROJECT_HTUI)
        .map(|run| run.queued_at)
        .max();
    assert!(
        fixture_newest.is_some_and(|newest| newest < base),
        "{CASE}: precondition: every fixture run of the project is queued before {base}, got \
         {fixture_newest:?}"
    );
    let mut shown = Vec::new();
    for n in 0..=i64::try_from(MEMORY_SHOWINGS_MAX).expect(CASE) {
        shown.push(
            showing_run(
                CASE,
                store,
                base + TimeDelta::seconds(n),
                &[(Some(trim.clone()), StepStatus::Done)],
                RunStatus::Done,
            )
            .await,
        );
    }
    assert_eq!(
        showing_runs(CASE, store, entry.id).await,
        shown[1..].iter().rev().copied().collect::<Vec<_>>(),
        "{CASE}: eleven runs showed it; the newest ten answer, newest first"
    );

    let window = i64::try_from(MEMORY_SHOWINGS_SCAN_RUNS).expect(CASE);
    for n in 1..window {
        showing_run(
            CASE,
            store,
            base + TimeDelta::minutes(1) + TimeDelta::seconds(n),
            &[],
            RunStatus::Cancelled,
        )
        .await;
    }
    assert_eq!(
        showing_runs(CASE, store, entry.id).await,
        vec![shown[MEMORY_SHOWINGS_MAX]],
        "{CASE}: behind 199 newer runs only the newest showing run is looked at"
    );
    showing_run(
        CASE,
        store,
        base + TimeDelta::minutes(1) + TimeDelta::seconds(window),
        &[],
        RunStatus::Cancelled,
    )
    .await;
    assert_eq!(
        showing_runs(CASE, store, entry.id).await,
        Vec::new(),
        "{CASE}: behind 200 newer runs none is"
    );
}

/// MOD-166 D4: setting trust is compare-and-set and always writes: `trusted` as asked,
/// person-touched, `version + 1` and a revision `trusted` or `untrusted` by its author, the
/// state, text and `confirmed_at` kept. A stale token diverges, a closed entry and an author
/// that names no row are refused.
pub(super) async fn memory_set_trusted_is_cas_with_a_revision<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_set_trusted_is_cas_with_a_revision";
    let entry = memory_create(CASE, store, ids::PROJECT_HTUI, "Trust", "Rely on it.").await;
    let flagged = flag_entry(CASE, store, &entry, SuspectReason::Usage, seam_clock()).await;

    let trusted = memory_updated(
        CASE,
        store
            .set_memory_trusted(entry.id, 2, true, ids::USER, Some(ids::BOX))
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            trusted.version,
            trusted.state,
            trusted.freshness.trusted,
            trusted.freshness.person_touched,
            trusted.freshness.suspect,
            trusted.confirmed_at,
        ),
        (
            3,
            MemoryState::Suspect,
            true,
            true,
            flagged.freshness.suspect,
            entry.confirmed_at,
        ),
        "{CASE}: trusted and person-touched; the state, suspicion and confirmed_at kept"
    );
    assert_eq!(
        newest_revision(CASE, store, entry.id).await,
        ("trusted".to_owned(), Some(ids::USER), Some(ids::BOX)),
        "{CASE}: a `trusted` revision by the person"
    );
    let same = memory_updated(
        CASE,
        store
            .set_memory_trusted(entry.id, 3, true, ids::USER, None)
            .await
            .expect(CASE),
    );
    assert_eq!(
        (same.version, same.freshness.trusted),
        (4, true),
        "{CASE}: an unchanged mark still writes"
    );
    let untrusted = memory_updated(
        CASE,
        store
            .set_memory_trusted(entry.id, 4, false, ids::USER, None)
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            untrusted.version,
            untrusted.freshness.trusted,
            untrusted.freshness.person_touched
        ),
        (5, false, true),
        "{CASE}: untrusted, and still person-touched"
    );
    assert_eq!(
        newest_revision(CASE, store, entry.id).await,
        ("untrusted".to_owned(), Some(ids::USER), None),
        "{CASE}: an `untrusted` revision"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![untrusted.clone()],
        "{CASE}: the head reads back as returned"
    );

    let history = memory_history(CASE, store, entry.id).await;
    assert_eq!(
        store
            .set_memory_trusted(entry.id, 3, true, ids::USER, None)
            .await
            .expect(CASE),
        MemoryUpdate::Diverged {
            head: untrusted.clone(),
            ancestor: history[2].clone(),
        },
        "{CASE}: a stale token diverges"
    );
    let ghost = store
        .set_memory_trusted(entry.id, 5, true, UserId::new(), None)
        .await;
    assert!(
        matches!(ghost, Err(StoreError::Constraint(_))),
        "{CASE}: an author that names no row is refused, got {ghost:?}"
    );
    memory_updated(
        CASE,
        store
            .retire_memory_entry(entry.id, 5, ids::USER, None)
            .await
            .expect(CASE),
    );
    assert_eq!(
        store
            .set_memory_trusted(entry.id, 6, true, ids::USER, None)
            .await,
        Err(StoreError::Constraint(memory_entry_closed(
            entry.id,
            MemoryState::Retired
        ))),
        "{CASE}: a closed entry is refused"
    );
}

/// MOD-166 D3: the sweep's flag is not a person's touch. A run's entry the sweep flagged sits
/// past version 1 untouched by any person, so the next capture on its folded subject supersedes
/// it, its suspicion kept on the closed row.
pub(super) async fn run_memory_supersedes_a_run_entry_the_sweep_flagged<S: WriteStore>(store: &S) {
    const CASE: &str = "run_memory_supersedes_a_run_entry_the_sweep_flagged";
    let a = Uuid::now_v7();
    let (_, _, step) = capture_step(CASE, store, a).await;
    let entry = run_entry_on(CASE, store, a, step, "Flaky test").await;
    let flagged = flag_entry(CASE, store, &entry, SuspectReason::Usage, seam_clock()).await;

    let next = run_memory_new(CASE, step, "flaky TEST", "Retry it once.");
    let new_id = next.id;
    match store
        .write_run_memory(StepFence::Lease(a), step, next)
        .await
        .expect(CASE)
    {
        RunMemoryWrite::Superseded { old, new } => {
            assert_eq!(
                (
                    old.id,
                    old.state,
                    old.version,
                    old.superseded_by,
                    old.freshness.suspect
                ),
                (
                    entry.id,
                    MemoryState::Superseded,
                    3,
                    Some(new_id),
                    flagged.freshness.suspect
                ),
                "{CASE}: the flagged entry is superseded, its suspicion kept"
            );
            assert_eq!(
                (new.id, new.state, new.version),
                (new_id, MemoryState::Active, 1),
                "{CASE}: the new entry is live"
            );
        }
        other => panic!("{CASE}: expected Superseded, got {other:?}"),
    }
}

/// MOD-166 D3, Q4: a run's entry a person re-confirmed, trusted, or trusted and then untrusted
/// is the person's: a capture on its folded subject answers `PersonHolds` and writes nothing.
pub(super) async fn run_memory_keeps_a_run_entry_a_person_reconfirmed_or_trusted<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "run_memory_keeps_a_run_entry_a_person_reconfirmed_or_trusted";
    let a = Uuid::now_v7();
    let (run, _, step) = capture_step(CASE, store, a).await;
    let retry = store.create_step(capture_row(run, 2)).await.expect(CASE).id;

    let reconfirmed = run_entry_on(CASE, store, a, step, "Reconfirmed").await;
    memory_updated(
        CASE,
        store
            .reconfirm_memory_entry(reconfirmed.id, 1, reconfirm_by_user(None, None))
            .await
            .expect(CASE),
    );
    let trusted = run_entry_on(CASE, store, a, step, "Trusted").await;
    memory_updated(
        CASE,
        store
            .set_memory_trusted(trusted.id, 1, true, ids::USER, None)
            .await
            .expect(CASE),
    );
    let untrusted = run_entry_on(CASE, store, a, step, "Untrusted").await;
    for (version, mark) in [(1, true), (2, false)] {
        memory_updated(
            CASE,
            store
                .set_memory_trusted(untrusted.id, version, mark, ids::USER, None)
                .await
                .expect(CASE),
        );
    }

    let before = memory_list(CASE, store, ids::PROJECT_HTUI, None).await;
    for (subject, holder) in [
        ("RECONFIRMED", reconfirmed.id),
        (" trusted", trusted.id),
        ("untrusted ", untrusted.id),
    ] {
        assert_eq!(
            store
                .write_run_memory(
                    StepFence::Lease(a),
                    retry,
                    run_memory_new(CASE, retry, subject, "A run's rewrite."),
                )
                .await
                .expect(CASE),
            RunMemoryWrite::PersonHolds { existing: holder },
            "{CASE}: `{subject}` is held by the person"
        );
    }
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        before,
        "{CASE}: nothing was written"
    );
}

/// MOD-166 D4: an amend keeps the state, so a person's amend of a suspect entry leaves it
/// suspect with its suspicion; the re-confirm is the explicit clear. A person's own entry is not
/// marked `person_touched` (D3, review L5).
pub(super) async fn memory_amend_keeps_a_suspect_entry_suspect<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_amend_keeps_a_suspect_entry_suspect";
    let entry = memory_create(CASE, store, ids::PROJECT_HTUI, "Amended", "Before.").await;
    let flagged = flag_entry(CASE, store, &entry, SuspectReason::Pin, seam_clock()).await;
    let amended = memory_updated(
        CASE,
        store
            .amend_memory_entry(entry.id, 2, memory_patch(CASE, None, Some("After.")))
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            amended.state,
            amended.version,
            amended.body.as_str(),
            amended.freshness.suspect,
            amended.freshness.person_touched,
        ),
        (
            MemoryState::Suspect,
            3,
            "After.",
            flagged.freshness.suspect,
            false,
        ),
        "{CASE}: the amend moved the text and kept the suspicion"
    );
}

/// The revalidate stage of `run` at `attempt`, on the light model.
pub(super) fn revalidate_row(run: RunId, attempt: i32) -> NewRunStep {
    NewRunStep {
        attempt,
        model: Some(CAPTURE_MODEL.to_owned()),
        ..role_step(
            run,
            REVALIDATE_POSITION,
            StepRole::Stage,
            None,
            Some(REVALIDATE_KEY),
        )
    }
}

/// A fresh run claimed by `owner`, its capture stage and its revalidate stage (MOD-166 M2 D1).
pub(super) async fn revalidate_step<S: WriteStore>(
    case: &str,
    store: &S,
    owner: Uuid,
) -> (RunId, StepId, StepId) {
    let (run, _, capture) = capture_step(case, store, owner).await;
    let step = store
        .create_step(revalidate_row(run, 1))
        .await
        .expect(case)
        .id;
    (run, capture, step)
}

/// A model's note, checked as the engine checks it.
pub(super) fn revalidation_note(case: &str, text: &str) -> SuspectNote {
    SuspectNote::new(text, &memory_scrubber()).expect(case)
}

/// The model's answer for `entry` at `version` under `owner`'s lease on `step`.
pub(super) async fn revalidate_entry<S: WriteStore>(
    store: &S,
    owner: Uuid,
    step: StepId,
    entry: MemoryEntryId,
    version: i32,
    answer: MemoryRevalidation,
) -> Result<MemoryUpdate, StoreError> {
    store
        .revalidate_memory_entry(StepFence::Lease(owner), step, entry, version, answer)
        .await
}

/// MOD-166 M2 D4 (A1): the model's re-confirm of a suspect run entry makes it active with no
/// suspicion, re-stamps every requirement at its current version, sets the usage baseline to the
/// counters and re-stamps `confirmed_at`, as a person's does, but leaves `person_touched` and
/// `trusted` as they were, and writes a `revalidated` revision with no author on the run's lease
/// box. A trusted, person-touched entry stays so.
pub(super) async fn revalidate_reconfirm_keeps_the_persons_marks_and_rebaselines<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "revalidate_reconfirm_keeps_the_persons_marks_and_rebaselines";
    let sto_1 = requirement_row(CASE, store, ids::REQ_STO_1).await;
    store
        .cite(
            ids::HTUI_ANA_2,
            ids::REQ_STO_1,
            CitationKind::Addresses,
            None,
        )
        .await
        .expect(CASE);
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let (_, capture, step) = revalidate_step(CASE, store, a).await;
    let plain = run_memory_created(
        CASE,
        store
            .write_run_memory(
                StepFence::Lease(a),
                capture,
                NewRunMemory {
                    requirements: vec![sto_1.key.clone()],
                    ..run_memory_new(CASE, capture, "Plain", "Rests on a requirement.")
                },
            )
            .await
            .expect(CASE),
    );
    let marked = run_entry_on(CASE, store, a, capture, "Marked").await;
    let marked = memory_updated(
        CASE,
        store
            .set_memory_trusted(marked.id, 1, true, ids::USER, None)
            .await
            .expect(CASE),
    );

    // Usage: another run's steps showed `plain` twice, once failing, then ended.
    let other = claimed(CASE, store, ids::HTUI_CLEAN_1, b, seam_clock()).await;
    let trim = trim_showing(&[shown_row(plain.id)]);
    shown_step(
        CASE,
        store,
        b,
        other,
        1,
        Some(&trim),
        Some(StepStatus::Done),
    )
    .await;
    shown_step(
        CASE,
        store,
        b,
        other,
        2,
        Some(&trim),
        Some(StepStatus::Failed),
    )
    .await;
    store
        .finish_run(other, RunStatus::Done, None, seam_clock())
        .await
        .expect(CASE);
    let sto_1 = requirement_updated(
        CASE,
        store
            .amend_requirement(
                ids::REQ_STO_1,
                sto_1.version,
                body_patch("Storage keeps every row."),
                ids::HTUI_FEAT_3,
            )
            .await
            .expect(CASE),
    );
    let flagged = flag_entry(
        CASE,
        store,
        &plain,
        SuspectReason::Requirement,
        seam_clock(),
    )
    .await;
    let flagged_marked = flag_entry(CASE, store, &marked, SuspectReason::Pin, seam_clock()).await;

    let done = memory_updated(
        CASE,
        revalidate_entry(
            store,
            a,
            step,
            plain.id,
            flagged.version,
            MemoryRevalidation::Reconfirm { pin_commit: None },
        )
        .await
        .expect(CASE),
    );
    assert_eq!(
        (
            done.state,
            done.version,
            done.freshness.suspect,
            done.freshness.suspect_note.clone(),
            done.freshness.person_touched,
            done.freshness.trusted,
        ),
        (MemoryState::Active, 3, None, None, false, false),
        "{CASE}: active again, nobody's mark moved"
    );
    assert_eq!(
        done.freshness.stamps,
        vec![RequirementStamp {
            requirement_id: sto_1.id,
            key: sto_1.key.clone(),
            version: sto_1.version,
        }],
        "{CASE}: the stamp moved to the requirement's current version"
    );
    assert_eq!(
        (done.usage, done.freshness.baseline),
        (
            MemoryUsage {
                shown: 2,
                done: 1,
                failed: 1,
            },
            MemoryBaseline {
                shown: 2,
                failed: 1,
            }
        ),
        "{CASE}: the baseline is the counters now"
    );
    assert!(
        done.confirmed_at > flagged.confirmed_at,
        "{CASE}: a re-confirm re-stamps confirmed_at"
    );
    assert_eq!(
        (done.body.as_str(), done.subject.as_str()),
        (plain.body.as_str(), plain.subject.as_str()),
        "{CASE}: the text is not the model's to move here"
    );
    assert_eq!(
        newest_revision(CASE, store, plain.id).await,
        ("revalidated".to_owned(), None, Some(ids::BOX)),
        "{CASE}: no author, the run's lease box"
    );

    let kept = memory_updated(
        CASE,
        revalidate_entry(
            store,
            a,
            step,
            marked.id,
            flagged_marked.version,
            MemoryRevalidation::Reconfirm { pin_commit: None },
        )
        .await
        .expect(CASE),
    );
    assert_eq!(
        (
            kept.state,
            kept.freshness.suspect,
            kept.freshness.trusted,
            kept.freshness.person_touched
        ),
        (MemoryState::Active, None, true, true),
        "{CASE}: a person's trust mark survives the model's re-confirm"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None)
            .await
            .into_iter()
            .filter(|row| row.id == plain.id || row.id == marked.id)
            .count(),
        2,
        "{CASE}: both heads read back"
    );
}

/// MOD-166 M2 D4: a model's re-confirm moves a pinned entry's commit only when it is given one,
/// on the run's lease box, leaving the repo and paths; without one the pin stays whole. A commit
/// for an unpinned entry is `MEMORY_ENTRY_HAS_NO_PIN`, a blank one `MEMORY_PIN_REFUSED`, and
/// neither writes anything.
pub(super) async fn revalidate_reconfirm_moves_the_pin_only_with_a_commit<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "revalidate_reconfirm_moves_the_pin_only_with_a_commit";
    let repo = freshness_repo(CASE, store, ids::PROJECT_HTUI, "core").await;
    let a = Uuid::now_v7();
    let (_, capture, step) = revalidate_step(CASE, store, a).await;
    let pinned = run_memory_created(
        CASE,
        store
            .write_run_memory(
                StepFence::Lease(a),
                capture,
                run_memory_pinned(CASE, capture, "Pinned", repo, &["src/lib.rs"]),
            )
            .await
            .expect(CASE),
    );
    let bare = run_entry_on(CASE, store, a, capture, "Bare").await;
    let flagged = flag_entry(CASE, store, &pinned, SuspectReason::Pin, seam_clock()).await;
    let flagged_bare = flag_entry(CASE, store, &bare, SuspectReason::Usage, seam_clock()).await;

    let same = memory_updated(
        CASE,
        revalidate_entry(
            store,
            a,
            step,
            pinned.id,
            flagged.version,
            MemoryRevalidation::Reconfirm { pin_commit: None },
        )
        .await
        .expect(CASE),
    );
    assert_eq!(
        (same.state, same.freshness.pin.clone()),
        (MemoryState::Active, flagged.freshness.pin.clone()),
        "{CASE}: without a commit the pin stays whole"
    );
    let flagged_again = flag_entry(CASE, store, &same, SuspectReason::Pin, seam_clock()).await;
    let moved = memory_updated(
        CASE,
        revalidate_entry(
            store,
            a,
            step,
            pinned.id,
            flagged_again.version,
            MemoryRevalidation::Reconfirm {
                pin_commit: Some(format!(" {PIN_COMMIT_LATER} ")),
            },
        )
        .await
        .expect(CASE),
    );
    let pin = moved.freshness.pin.expect("still pinned");
    let before = flagged.freshness.pin.expect("pinned");
    assert_eq!(
        (pin.commit.as_str(), pin.box_id, pin.repo_id, pin.paths),
        (
            PIN_COMMIT_LATER,
            Some(ids::BOX),
            before.repo_id,
            before.paths
        ),
        "{CASE}: the commit moved (trimmed) on the lease box; repo and paths stayed"
    );

    let history = memory_list(CASE, store, ids::PROJECT_HTUI, None).await;
    let no_pin = revalidate_entry(
        store,
        a,
        step,
        bare.id,
        flagged_bare.version,
        MemoryRevalidation::Reconfirm {
            pin_commit: Some(PIN_COMMIT.to_owned()),
        },
    )
    .await;
    assert!(
        refused_by_code(&no_pin, MEMORY_ENTRY_HAS_NO_PIN),
        "{CASE}: a commit for an unpinned entry is refused, got {no_pin:?}"
    );
    let blank = revalidate_entry(
        store,
        a,
        step,
        pinned.id,
        moved.version,
        MemoryRevalidation::Reconfirm {
            pin_commit: Some("  ".to_owned()),
        },
    )
    .await;
    assert!(
        refused_by_code(&blank, MEMORY_PIN_REFUSED),
        "{CASE}: a blank commit is refused, got {blank:?}"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        history,
        "{CASE}: neither refusal wrote"
    );
}

/// MOD-166 M2 D4: the model retires a suspect run entry (`revalidation_retired`, no author, the
/// suspicion kept). A person's entry, a person-touched run entry and a trusted one are refused
/// with `MEMORY_NOT_MODEL_RETIRABLE`; an entry that is not suspect is
/// `MEMORY_ENTRY_NOT_SUSPECT`. A refusal writes nothing.
pub(super) async fn revalidate_retires_a_run_entry_and_refuses_a_persons<S: WriteStore>(store: &S) {
    const CASE: &str = "revalidate_retires_a_run_entry_and_refuses_a_persons";
    let a = Uuid::now_v7();
    let (_, capture, step) = revalidate_step(CASE, store, a).await;
    let plain = run_entry_on(CASE, store, a, capture, "Plain").await;
    let theirs = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Theirs",
        "A person wrote it.",
    )
    .await;
    let touched = run_entry_on(CASE, store, a, capture, "Touched").await;
    let trusted = run_entry_on(CASE, store, a, capture, "Trusted").await;
    let calm = run_entry_on(CASE, store, a, step, "Calm").await;

    let at = seam_clock();
    let plain = flag_entry(CASE, store, &plain, SuspectReason::Pin, at).await;
    let theirs = flag_entry(CASE, store, &theirs, SuspectReason::Pin, at).await;
    let touched = flag_entry(CASE, store, &touched, SuspectReason::Pin, at).await;
    let touched = memory_updated(
        CASE,
        store
            .amend_memory_entry(
                touched.id,
                touched.version,
                memory_patch(CASE, None, Some("Amended by a person.")),
            )
            .await
            .expect(CASE),
    );
    let trusted = flag_entry(CASE, store, &trusted, SuspectReason::Pin, at).await;
    let trusted = memory_updated(
        CASE,
        store
            .set_memory_trusted(trusted.id, trusted.version, true, ids::USER, None)
            .await
            .expect(CASE),
    );

    let before = memory_list(CASE, store, ids::PROJECT_HTUI, None).await;
    for (entry, what) in [
        (&theirs, "a person's entry"),
        (&touched, "a person-touched run entry"),
        (&trusted, "a trusted run entry"),
    ] {
        let refused = revalidate_entry(
            store,
            a,
            step,
            entry.id,
            entry.version,
            MemoryRevalidation::Retire,
        )
        .await;
        assert!(
            refused_by_code(&refused, MEMORY_NOT_MODEL_RETIRABLE),
            "{CASE}: {what} is refused, got {refused:?}"
        );
    }
    let active = revalidate_entry(
        store,
        a,
        step,
        calm.id,
        calm.version,
        MemoryRevalidation::Retire,
    )
    .await;
    assert!(
        refused_by_code(&active, MEMORY_ENTRY_NOT_SUSPECT),
        "{CASE}: an active entry is not retired, got {active:?}"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        before,
        "{CASE}: the refusals wrote nothing"
    );

    let retired = memory_updated(
        CASE,
        revalidate_entry(
            store,
            a,
            step,
            plain.id,
            plain.version,
            MemoryRevalidation::Retire,
        )
        .await
        .expect(CASE),
    );
    assert_eq!(
        (
            retired.state,
            retired.version,
            retired.freshness.suspect,
            retired.confirmed_at
        ),
        (
            MemoryState::Retired,
            plain.version + 1,
            plain.freshness.suspect,
            plain.confirmed_at
        ),
        "{CASE}: retired, the suspicion and confirmed_at kept"
    );
    assert_eq!(
        newest_revision(CASE, store, plain.id).await,
        ("revalidation_retired".to_owned(), None, Some(ids::BOX)),
        "{CASE}: no author, the lease box"
    );
    let again = revalidate_entry(
        store,
        a,
        step,
        plain.id,
        retired.version,
        MemoryRevalidation::Retire,
    )
    .await;
    assert_eq!(
        again,
        Err(StoreError::Constraint(memory_entry_closed(
            plain.id,
            MemoryState::Retired
        ))),
        "{CASE}: a closed entry is refused"
    );
}

/// MOD-166 M2 D4: a decline keeps the entry suspect with a note, `version + 1` and a
/// `revalidation_declined` revision; the text, the suspicion and `confirmed_at` stay. Any other
/// revise clears the note: a person's re-confirm, amend and trust mark each do.
pub(super) async fn revalidate_decline_keeps_suspect_and_a_person_clears_the_note<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "revalidate_decline_keeps_suspect_and_a_person_clears_the_note";
    let a = Uuid::now_v7();
    let (_, _, step) = revalidate_step(CASE, store, a).await;
    let entry = memory_create(CASE, store, ids::PROJECT_HTUI, "Held", "A person wrote it.").await;
    let flagged = flag_entry(CASE, store, &entry, SuspectReason::Pin, seam_clock()).await;

    let declined = memory_updated(
        CASE,
        revalidate_entry(
            store,
            a,
            step,
            entry.id,
            flagged.version,
            MemoryRevalidation::Decline {
                note: revalidation_note(CASE, "  The file moved; a person should decide.  "),
            },
        )
        .await
        .expect(CASE),
    );
    assert_eq!(
        (
            declined.state,
            declined.version,
            declined.freshness.suspect,
            declined.freshness.suspect_note.as_deref(),
            declined.body.as_str(),
            declined.confirmed_at,
        ),
        (
            MemoryState::Suspect,
            flagged.version + 1,
            flagged.freshness.suspect,
            Some("The file moved; a person should decide."),
            flagged.body.as_str(),
            flagged.confirmed_at,
        ),
        "{CASE}: still suspect, the note set, nothing else moved"
    );
    assert_eq!(
        newest_revision(CASE, store, entry.id).await,
        ("revalidation_declined".to_owned(), None, Some(ids::BOX)),
        "{CASE}: no author, the lease box"
    );
    assert_eq!(
        memory_list(
            CASE,
            store,
            ids::PROJECT_HTUI,
            Some(vec![MemoryState::Suspect])
        )
        .await,
        vec![declined.clone()],
        "{CASE}: the note reads back"
    );

    let amended = memory_updated(
        CASE,
        store
            .amend_memory_entry(
                entry.id,
                declined.version,
                memory_patch(CASE, None, Some("Amended.")),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (amended.state, amended.freshness.suspect_note.clone()),
        (MemoryState::Suspect, None),
        "{CASE}: a person's amend clears the note"
    );
    let second = memory_updated(
        CASE,
        revalidate_entry(
            store,
            a,
            step,
            entry.id,
            amended.version,
            MemoryRevalidation::Decline {
                note: revalidation_note(CASE, "Still not mine to move."),
            },
        )
        .await
        .expect(CASE),
    );
    assert_eq!(
        second.freshness.suspect_note.as_deref(),
        Some("Still not mine to move."),
        "{CASE}: a note can be set again once cleared"
    );
    let trusted = memory_updated(
        CASE,
        store
            .set_memory_trusted(entry.id, second.version, true, ids::USER, None)
            .await
            .expect(CASE),
    );
    assert_eq!(
        trusted.freshness.suspect_note, None,
        "{CASE}: a trust mark clears the note"
    );
    let third = memory_updated(
        CASE,
        revalidate_entry(
            store,
            a,
            step,
            entry.id,
            trusted.version,
            MemoryRevalidation::Decline {
                note: revalidation_note(CASE, "Trusted, so a person's call."),
            },
        )
        .await
        .expect(CASE),
    );
    let reconfirmed = memory_updated(
        CASE,
        store
            .reconfirm_memory_entry(entry.id, third.version, reconfirm_by_user(None, None))
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            reconfirmed.state,
            reconfirmed.freshness.suspect,
            reconfirmed.freshness.suspect_note
        ),
        (MemoryState::Active, None, None),
        "{CASE}: a person's re-confirm clears the note with the suspicion"
    );

    let active = revalidate_entry(
        store,
        a,
        step,
        entry.id,
        reconfirmed.version,
        MemoryRevalidation::Decline {
            note: revalidation_note(CASE, "Nothing to decline."),
        },
    )
    .await;
    assert!(
        refused_by_code(&active, MEMORY_ENTRY_NOT_SUSPECT),
        "{CASE}: only a suspect entry is declined, got {active:?}"
    );
}

/// MOD-166 M2 D3: every answer is compare-and-set on the version the turn read. A token an
/// overlapping writer moved past answers `Diverged` with the head and the revision at the token,
/// writes nothing, and an unknown entry is `NotFound`.
pub(super) async fn revalidate_with_a_stale_version_diverges<S: WriteStore>(store: &S) {
    const CASE: &str = "revalidate_with_a_stale_version_diverges";
    let a = Uuid::now_v7();
    let (_, capture, step) = revalidate_step(CASE, store, a).await;
    let entry = run_entry_on(CASE, store, a, capture, "Overlap").await;
    let flagged = flag_entry(CASE, store, &entry, SuspectReason::Pin, seam_clock()).await;
    let moved = memory_updated(
        CASE,
        store
            .reconfirm_memory_entry(entry.id, flagged.version, reconfirm_by_user(None, None))
            .await
            .expect(CASE),
    );
    let history = memory_history(CASE, store, entry.id).await;

    for answer in [
        MemoryRevalidation::Reconfirm { pin_commit: None },
        MemoryRevalidation::Retire,
        MemoryRevalidation::Decline {
            note: revalidation_note(CASE, "Late."),
        },
    ] {
        assert_eq!(
            revalidate_entry(store, a, step, entry.id, flagged.version, answer.clone())
                .await
                .expect(CASE),
            MemoryUpdate::Diverged {
                head: moved.clone(),
                ancestor: history[1].clone(),
            },
            "{CASE}: {answer:?} on a stale token diverges"
        );
    }
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![moved],
        "{CASE}: nothing was written"
    );
    let ghost = MemoryEntryId::new();
    let missing = revalidate_entry(
        store,
        a,
        step,
        ghost,
        1,
        MemoryRevalidation::Reconfirm { pin_commit: None },
    )
    .await;
    assert!(
        matches!(&missing, Err(StoreError::NotFound { entity: "memory_entry", id }) if *id == ghost.to_string()),
        "{CASE}: an unknown entry is NotFound, got {missing:?}"
    );
}

/// MOD-166 M2 D4: the step must be the run's revalidate stage and the fence must hold, as for
/// `write_run_memory`. An unknown step is `NotFound`, an unleased or a stranger's fence and the
/// old owner's after another took the run are `Fenced`, any other step is
/// `MEMORY_NEEDS_A_REVALIDATE_STEP`, and an entry of another project is `NotFound`. Nothing is
/// written.
pub(super) async fn revalidate_refuses_a_lost_fence_a_wrong_step_and_a_foreign_entry<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "revalidate_refuses_a_lost_fence_a_wrong_step_and_a_foreign_entry";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let (run, capture, step) = revalidate_step(CASE, store, a).await;
    let ordinary = store
        .create_step(new_run_step(run, 1, 1, 0))
        .await
        .expect(CASE)
        .id;
    let entry = run_entry_on(CASE, store, a, capture, "Fenced").await;
    let flagged = flag_entry(CASE, store, &entry, SuspectReason::Pin, seam_clock()).await;
    let elsewhere = memory_create(
        CASE,
        store,
        ids::PROJECT_AGY,
        "Elsewhere",
        "Another project.",
    )
    .await;
    let elsewhere = flag_entry(CASE, store, &elsewhere, SuspectReason::Pin, seam_clock()).await;
    let answer = || MemoryRevalidation::Reconfirm { pin_commit: None };
    let before = memory_list(CASE, store, ids::PROJECT_HTUI, None).await;

    let unknown = StepId::new();
    let missing = store
        .revalidate_memory_entry(
            StepFence::Lease(a),
            unknown,
            entry.id,
            flagged.version,
            answer(),
        )
        .await;
    assert!(
        matches!(&missing, Err(StoreError::NotFound { entity: "run_step", id }) if *id == unknown.to_string()),
        "{CASE}: an unknown step is NotFound, got {missing:?}"
    );
    for fence in [StepFence::Unleased, StepFence::Lease(b)] {
        let refused = store
            .revalidate_memory_entry(fence, step, entry.id, flagged.version, answer())
            .await;
        assert!(
            matches!(refused, Err(StoreError::Fenced { step: s }) if s == step),
            "{CASE}: {fence:?} is fenced, got {refused:?}"
        );
    }
    for (wrong, what) in [
        (capture, "the capture stage"),
        (ordinary, "an ordinary step"),
    ] {
        let refused = store
            .revalidate_memory_entry(
                StepFence::Lease(a),
                wrong,
                entry.id,
                flagged.version,
                answer(),
            )
            .await;
        assert!(
            refused_by_code(&refused, MEMORY_NEEDS_A_REVALIDATE_STEP),
            "{CASE}: {what} is refused with the code word, got {refused:?}"
        );
    }
    let foreign = revalidate_entry(store, a, step, elsewhere.id, elsewhere.version, answer()).await;
    assert!(
        matches!(&foreign, Err(StoreError::NotFound { entity: "memory_entry", id }) if *id == elsewhere.id.to_string()),
        "{CASE}: another project's entry is NotFound, got {foreign:?}"
    );
    // Review R1a S1: the project is checked before the compare-and-set reads anything, so a
    // closed foreign entry at its version, and a foreign entry at a version no revision
    // carries, are NotFound too, never `memory_entry_closed` or `memory_entry_revision`.
    let closed = memory_create(
        CASE,
        store,
        ids::PROJECT_AGY,
        "Elsewhere retired",
        "Another project, retired.",
    )
    .await;
    let closed = memory_updated(
        CASE,
        store
            .retire_memory_entry(closed.id, closed.version, ids::USER, Some(ids::BOX))
            .await
            .expect(CASE),
    );
    for (foreign, version, what) in [
        (
            closed.id,
            closed.version,
            "a closed foreign entry at its version",
        ),
        (
            elsewhere.id,
            elsewhere.version + 40,
            "a foreign entry at a version with no revision",
        ),
    ] {
        let refused = revalidate_entry(store, a, step, foreign, version, answer()).await;
        assert!(
            matches!(&refused, Err(StoreError::NotFound { entity: "memory_entry", id }) if *id == foreign.to_string()),
            "{CASE}: {what} is NotFound, got {refused:?}"
        );
    }
    taken_by(CASE, store, run, a, b).await;
    let stale = revalidate_entry(store, a, step, entry.id, flagged.version, answer()).await;
    assert!(
        matches!(stale, Err(StoreError::Fenced { step: s }) if s == step),
        "{CASE}: A's answer after B took the run is fenced, got {stale:?}"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        before,
        "{CASE}: no refusal wrote"
    );
    memory_updated(
        CASE,
        revalidate_entry(store, b, step, entry.id, flagged.version, answer())
            .await
            .expect(CASE),
    );
}

/// MOD-166 M2 D5: `write_run_memory` takes a revalidate stage as well as a capture stage, and the
/// rules are unchanged. From the revalidate row a write supersedes a suspect run entry on the
/// folded subject, citing the row's own run; a person's entry, and a run entry a person
/// re-confirmed, keep their subject (`PersonHolds`) and write nothing; the collect stage is
/// still refused.
pub(super) async fn run_memory_from_a_revalidate_step_supersedes_a_run_entry_only<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "run_memory_from_a_revalidate_step_supersedes_a_run_entry_only";
    let a = Uuid::now_v7();
    let (run, capture, step) = revalidate_step(CASE, store, a).await;
    let entry = run_entry_on(CASE, store, a, capture, "Flaky test").await;
    let flagged = flag_entry(CASE, store, &entry, SuspectReason::Usage, seam_clock()).await;
    let theirs = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Theirs",
        "A person wrote it.",
    )
    .await;
    let theirs = flag_entry(CASE, store, &theirs, SuspectReason::Pin, seam_clock()).await;
    let confirmed = run_entry_on(CASE, store, a, capture, "Confirmed").await;
    memory_updated(
        CASE,
        store
            .reconfirm_memory_entry(confirmed.id, 1, reconfirm_by_user(None, None))
            .await
            .expect(CASE),
    );

    let before = memory_list(CASE, store, ids::PROJECT_HTUI, None).await;
    for (subject, holder) in [(" THEIRS", theirs.id), ("confirmed", confirmed.id)] {
        assert_eq!(
            store
                .write_run_memory(
                    StepFence::Lease(a),
                    step,
                    run_memory_new(CASE, step, subject, "A model's rewrite."),
                )
                .await
                .expect(CASE),
            RunMemoryWrite::PersonHolds { existing: holder },
            "{CASE}: `{subject}` stays the person's"
        );
    }
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        before,
        "{CASE}: nothing was written"
    );

    let next = run_memory_new(CASE, step, "flaky TEST", "Retry it once.");
    let new_id = next.id;
    match store
        .write_run_memory(StepFence::Lease(a), step, next)
        .await
        .expect(CASE)
    {
        RunMemoryWrite::Superseded { old, new } => {
            assert_eq!(
                (old.id, old.state, old.superseded_by, old.freshness.suspect),
                (
                    entry.id,
                    MemoryState::Superseded,
                    Some(new_id),
                    flagged.freshness.suspect
                ),
                "{CASE}: the suspect entry is superseded"
            );
            let provenance = new.provenance.expect("a run's entry");
            assert_eq!(
                (
                    new.id,
                    new.state,
                    new.source,
                    provenance.run_id,
                    provenance.step_id
                ),
                (
                    new_id,
                    MemoryState::Active,
                    MemorySource::Run,
                    Some(run),
                    Some(step)
                ),
                "{CASE}: the new entry is the revalidate row's"
            );
        }
        other => panic!("{CASE}: expected Superseded, got {other:?}"),
    }
    let collect = store
        .create_step(role_step(run, -1, StepRole::Stage, None, Some("collect")))
        .await
        .expect(CASE)
        .id;
    let refused = store
        .write_run_memory(
            StepFence::Lease(a),
            collect,
            run_memory_new(CASE, collect, "Collect", "Not a memory stage."),
        )
        .await;
    assert!(
        refused_by_code(&refused, MEMORY_NEEDS_A_CAPTURE_STEP),
        "{CASE}: the collect stage is still refused, got {refused:?}"
    );
}

/// MOD-166 M2 A2: `carry_stamps` stamps the named requirements at their current version whether
/// or not the run's item cites them (an amend from a run that does not cite what the old entry
/// rested on keeps its stamps), after the cited keys, once per requirement and key, at most
/// [`MEMORY_STAMPS_MAX`]; an id naming no requirement is dropped.
pub(super) async fn run_memory_carries_the_stamps_it_is_told_to<S: WriteStore>(store: &S) {
    const CASE: &str = "run_memory_carries_the_stamps_it_is_told_to";
    let ent_1 = requirement_row(CASE, store, ids::REQ_ENT_1).await;
    let sto_1 = requirement_row(CASE, store, ids::REQ_STO_1).await;
    store
        .cite(
            ids::HTUI_ANA_2,
            ids::REQ_ENT_1,
            CitationKind::Addresses,
            None,
        )
        .await
        .expect(CASE);
    let a = Uuid::now_v7();
    let (_, capture, _) = revalidate_step(CASE, store, a).await;
    let stamp = |requirement: &Requirement| RequirementStamp {
        requirement_id: requirement.id,
        key: requirement.key.clone(),
        version: requirement.version,
    };

    let written = run_memory_created(
        CASE,
        store
            .write_run_memory(
                StepFence::Lease(a),
                capture,
                NewRunMemory {
                    requirements: vec![ent_1.key.clone()],
                    carry_stamps: vec![
                        ids::REQ_STO_1,
                        ids::REQ_ENT_1,
                        ids::REQ_STO_1,
                        RequirementId::new(),
                    ],
                    ..run_memory_new(CASE, capture, "Carried", "Rests on two requirements.")
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        written.freshness.stamps,
        vec![stamp(&ent_1), stamp(&sto_1)],
        "{CASE}: the cited key first, the carried one after it, each once; the unknown id dropped"
    );

    let sto_2 = requirement_updated(
        CASE,
        store
            .amend_requirement(
                ids::REQ_STO_1,
                sto_1.version,
                body_patch("Storage keeps every row, twice."),
                ids::HTUI_FEAT_3,
            )
            .await
            .expect(CASE),
    );
    let only_carried = run_memory_created(
        CASE,
        store
            .write_run_memory(
                StepFence::Lease(a),
                capture,
                NewRunMemory {
                    carry_stamps: vec![ids::REQ_STO_1],
                    ..run_memory_new(CASE, capture, "Only carried", "Cites nothing.")
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        only_carried.freshness.stamps,
        vec![stamp(&sto_2)],
        "{CASE}: a carried stamp is at the requirement's current version"
    );
}

/// MOD-166 M2 D3, D5 (review R1a S3): an amend's write is compare-and-set. With `supersedes`
/// naming the subject's live holder at its version, the write supersedes it as a capture's
/// does; `supersedes: None` still supersedes whatever run entry holds the subject.
pub(super) async fn run_memory_supersede_at_its_version_replaces_the_holder<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "run_memory_supersede_at_its_version_replaces_the_holder";
    let a = Uuid::now_v7();
    let (_, capture, step) = revalidate_step(CASE, store, a).await;
    let entry = run_entry_on(CASE, store, a, capture, "Amended").await;
    let flagged = flag_entry(CASE, store, &entry, SuspectReason::Pin, seam_clock()).await;

    let amend = NewRunMemory {
        supersedes: Some((entry.id, flagged.version)),
        ..run_memory_new(CASE, step, " AMENDED", "The amend.")
    };
    let amend_id = amend.id;
    match store
        .write_run_memory(StepFence::Lease(a), step, amend)
        .await
        .expect(CASE)
    {
        RunMemoryWrite::Superseded { old, new } => {
            assert_eq!(
                (old.id, old.state, old.superseded_by, old.version),
                (
                    entry.id,
                    MemoryState::Superseded,
                    Some(amend_id),
                    flagged.version + 1
                ),
                "{CASE}: the holder at the version read is superseded"
            );
            assert_eq!(
                (new.id, new.state),
                (amend_id, MemoryState::Active),
                "{CASE}: the amend is the live entry"
            );
        }
        other => panic!("{CASE}: expected Superseded, got {other:?}"),
    }

    let capture_write = run_memory_new(CASE, step, "amended", "A capture's rewrite.");
    let capture_id = capture_write.id;
    match store
        .write_run_memory(StepFence::Lease(a), step, capture_write)
        .await
        .expect(CASE)
    {
        RunMemoryWrite::Superseded { old, new } => assert_eq!(
            (old.id, old.superseded_by, new.id),
            (amend_id, Some(capture_id), capture_id),
            "{CASE}: `supersedes: None` supersedes the run entry holding the subject"
        ),
        other => panic!("{CASE}: expected Superseded, got {other:?}"),
    }
}

/// MOD-166 M2 D3, D5 (review R1a S3): an amend whose holder moved writes nothing. A stale
/// version (a re-confirm landed in the window), a holder retired in the window, no holder at
/// all, and a holder that is another entry are each refused with [`MEMORY_SUPERSEDE_MOVED`]; a
/// person's holder still answers `PersonHolds` first, whatever version the amend read.
pub(super) async fn run_memory_supersede_refuses_a_moved_holder<S: WriteStore>(store: &S) {
    const CASE: &str = "run_memory_supersede_refuses_a_moved_holder";
    let a = Uuid::now_v7();
    let (_, capture, step) = revalidate_step(CASE, store, a).await;
    let moved = run_entry_on(CASE, store, a, capture, "Moved").await;
    let moved_on = flag_entry(CASE, store, &moved, SuspectReason::Pin, seam_clock()).await;
    let retired = run_entry_on(CASE, store, a, capture, "Retired").await;
    let retired = memory_updated(
        CASE,
        store
            .retire_memory_entry(retired.id, retired.version, ids::USER, Some(ids::BOX))
            .await
            .expect(CASE),
    );
    let theirs = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Theirs",
        "A person wrote it.",
    )
    .await;
    let before = memory_list(CASE, store, ids::PROJECT_HTUI, None).await;

    for (subject, supersedes, what) in [
        ("moved", (moved.id, moved.version), "a stale version"),
        ("retired", (retired.id, retired.version), "a retired holder"),
        ("Nobody", (MemoryEntryId::new(), 1), "no holder"),
        (
            "moved",
            (retired.id, moved_on.version),
            "another entry holding the subject",
        ),
    ] {
        let refused = store
            .write_run_memory(
                StepFence::Lease(a),
                step,
                NewRunMemory {
                    supersedes: Some(supersedes),
                    ..run_memory_new(CASE, step, subject, "The amend.")
                },
            )
            .await;
        assert!(
            refused_by_code(&refused, MEMORY_SUPERSEDE_MOVED),
            "{CASE}: {what} is refused with the code word, got {refused:?}"
        );
    }
    assert_eq!(
        store
            .write_run_memory(
                StepFence::Lease(a),
                step,
                NewRunMemory {
                    supersedes: Some((theirs.id, theirs.version + 1)),
                    ..run_memory_new(CASE, step, "theirs", "A model's rewrite.")
                },
            )
            .await
            .expect(CASE),
        RunMemoryWrite::PersonHolds {
            existing: theirs.id
        },
        "{CASE}: a person's holder answers first"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        before,
        "{CASE}: no refusal wrote"
    );
}

/// MOD-166 D4 (review M2): the sweep's `at` keeps what Postgres keeps, [`TIMESTAMPTZ_DIGITS`] of
/// its fraction, in both stores. A flag at a nanosecond instant records `suspect_since`
/// truncated to the microsecond, and the auto-retire judges its period on truncated instants: an
/// `at` a few hundred nanoseconds past the due microsecond retires the entry in both.
pub(super) async fn memory_flag_keeps_microseconds_as_postgres_does<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_flag_keeps_microseconds_as_postgres_does";
    let period = TimeDelta::days(30);
    let since = seam_clock() + TimeDelta::nanoseconds(1_500);
    let truncated = since.trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let a = Uuid::now_v7();
    let (_, _, step) = capture_step(CASE, store, a).await;
    let entry = run_entry_on(CASE, store, a, step, "Nanoseconds").await;

    let flagged = flag_entry(CASE, store, &entry, SuspectReason::Usage, since).await;
    assert_eq!(
        flagged.freshness.suspect,
        Some(MemorySuspicion {
            reason: SuspectReason::Usage,
            since: truncated,
        }),
        "{CASE}: suspect_since keeps microseconds, as Postgres does"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![flagged.clone()],
        "{CASE}: the head reads back as returned"
    );

    let retired = memory_updated(
        CASE,
        store
            .auto_retire_memory(
                entry.id,
                flagged.version,
                period,
                None,
                truncated + period + TimeDelta::nanoseconds(300),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (retired.state, retired.freshness.suspect),
        (MemoryState::Retired, flagged.freshness.suspect),
        "{CASE}: due at the truncated instant, so a sub-microsecond `at` past it retires"
    );
}

/// MOD-166 D4 (review M3): a pin's commit is stored trimmed on every write path, and a
/// re-confirm's blank commit is `MEMORY_PIN_REFUSED`, judged before the entry is read, writing
/// nothing.
pub(super) async fn memory_pin_commit_is_trimmed_and_never_blank<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_pin_commit_is_trimmed_and_never_blank";
    let repo = freshness_repo(CASE, store, ids::PROJECT_HTUI, "core").await;
    let a = Uuid::now_v7();
    let (_, _, step) = capture_step(CASE, store, a).await;
    let mut padded = run_memory_pinned(CASE, step, "Padded", repo, &["src/lib.rs"]);
    if let Some(pin) = padded.pin.as_mut() {
        pin.commit = format!("  {PIN_COMMIT}\n");
    }
    let written = run_memory_created(
        CASE,
        store
            .write_run_memory(StepFence::Lease(a), step, padded)
            .await
            .expect(CASE),
    );
    assert_eq!(
        written
            .freshness
            .pin
            .as_ref()
            .map(|pin| pin.commit.as_str()),
        Some(PIN_COMMIT),
        "{CASE}: a capture's commit is stored trimmed"
    );

    for blank in ["", "   ", "\t\n"] {
        let refused = store
            .reconfirm_memory_entry(
                written.id,
                1,
                reconfirm_by_user(Some(blank), Some(ids::BOX)),
            )
            .await;
        assert!(
            refused_by_code(&refused, MEMORY_PIN_REFUSED),
            "{CASE}: the blank commit {blank:?} is refused, got {refused:?}"
        );
    }
    let unknown = store
        .reconfirm_memory_entry(MemoryEntryId::new(), 1, reconfirm_by_user(Some(" "), None))
        .await;
    assert!(
        refused_by_code(&unknown, MEMORY_PIN_REFUSED),
        "{CASE}: a blank commit is judged before the entry is read, got {unknown:?}"
    );
    assert_eq!(
        memory_history(CASE, store, written.id).await.len(),
        1,
        "{CASE}: no refusal wrote a revision"
    );

    let moved = memory_updated(
        CASE,
        store
            .reconfirm_memory_entry(
                written.id,
                1,
                reconfirm_by_user(Some(&format!(" {PIN_COMMIT_LATER}\t")), None),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        moved.freshness.pin.as_ref().map(|pin| pin.commit.as_str()),
        Some(PIN_COMMIT_LATER),
        "{CASE}: a re-confirm's commit is stored trimmed"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![moved],
        "{CASE}: the head reads back as returned"
    );
}

/// MOD-166 D4, D5 (review L7): trust exempts an entry from demotion, so the store refuses the
/// sweep's `usage` flag on a trusted entry (`MEMORY_ENTRY_TRUSTED`, after the divergence and the
/// `active` check) and writes nothing. A pin or requirement flag still lands on it, and once
/// untrusted the usage flag does too.
pub(super) async fn memory_flag_usage_refuses_a_trusted_entry<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_flag_usage_refuses_a_trusted_entry";
    let at = seam_clock();
    let entry = memory_create(CASE, store, ids::PROJECT_HTUI, "Trusted", "Relied on.").await;
    let trusted = memory_updated(
        CASE,
        store
            .set_memory_trusted(entry.id, 1, true, ids::USER, None)
            .await
            .expect(CASE),
    );

    let refused = store
        .flag_memory_suspect(entry.id, trusted.version, SuspectReason::Usage, None, at)
        .await;
    assert!(
        refused_by_code(&refused, MEMORY_ENTRY_TRUSTED),
        "{CASE}: a trusted entry is not demoted, got {refused:?}"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![trusted.clone()],
        "{CASE}: the refusal wrote nothing"
    );
    assert_eq!(
        memory_history(CASE, store, entry.id).await.len(),
        2,
        "{CASE}: and no revision"
    );
    assert!(
        matches!(
            store
                .flag_memory_suspect(entry.id, 1, SuspectReason::Usage, None, at)
                .await
                .expect(CASE),
            MemoryUpdate::Diverged { .. }
        ),
        "{CASE}: a stale token diverges first"
    );

    let flagged = flag_entry(CASE, store, &trusted, SuspectReason::Requirement, at).await;
    assert_eq!(
        (flagged.state, flagged.freshness.trusted),
        (MemoryState::Suspect, true),
        "{CASE}: a requirement flag lands on a trusted entry"
    );
    let again = store
        .flag_memory_suspect(entry.id, flagged.version, SuspectReason::Usage, None, at)
        .await;
    assert!(
        refused_by_code(&again, MEMORY_ENTRY_NOT_ACTIVE),
        "{CASE}: a suspect entry is refused as not active first, got {again:?}"
    );

    let other = memory_create(CASE, store, ids::PROJECT_HTUI, "Untrusted", "Doubted.").await;
    for (version, mark) in [(1, true), (2, false)] {
        memory_updated(
            CASE,
            store
                .set_memory_trusted(other.id, version, mark, ids::USER, None)
                .await
                .expect(CASE),
        );
    }
    let demoted = memory_updated(
        CASE,
        store
            .flag_memory_suspect(other.id, 3, SuspectReason::Usage, None, at)
            .await
            .expect(CASE),
    );
    assert_eq!(
        demoted.state,
        MemoryState::Suspect,
        "{CASE}: an untrusted entry is demoted"
    );
}

/// MOD-166 D3, D5 (engine review M2, store review L5): an amend changes the text, so it sets the
/// usage baseline to the counters as a re-confirm does, and keeps the stamps. Only a run's entry
/// turns `person_touched`: a person's entry is the person's whatever the flag says, and the 0046
/// backfill marks none, so the flag means the same on a person's entry amended before and after.
pub(super) async fn memory_amend_rebaselines_and_touches_only_a_run_entry<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "memory_amend_rebaselines_and_touches_only_a_run_entry";
    let a = Uuid::now_v7();
    let (run, _, step) = capture_step(CASE, store, a).await;
    let ran = run_entry_on(CASE, store, a, step, "Run entry").await;
    let person = memory_create(CASE, store, ids::PROJECT_HTUI, "Person entry", "Theirs.").await;
    let trim = trim_showing(&[shown_row(ran.id), shown_row(person.id)]);
    shown_step(CASE, store, a, run, 1, Some(&trim), Some(StepStatus::Done)).await;
    shown_step(
        CASE,
        store,
        a,
        run,
        2,
        Some(&trim),
        Some(StepStatus::Failed),
    )
    .await;
    store
        .finish_run(run, RunStatus::Done, None, seam_clock())
        .await
        .expect(CASE);

    for (entry, touched) in [(&ran, true), (&person, false)] {
        let usage = usage_of(CASE, store, entry.id).await;
        assert_eq!(
            (usage.shown, usage.failed),
            (2, 1),
            "{CASE}: `{}` was shown twice, failed once",
            entry.subject
        );
        let amended = memory_updated(
            CASE,
            store
                .amend_memory_entry(entry.id, 1, memory_patch(CASE, None, Some("Amended.")))
                .await
                .expect(CASE),
        );
        assert_eq!(
            (
                amended.freshness.baseline.shown,
                amended.freshness.baseline.failed,
                amended.freshness.person_touched,
                amended.freshness.stamps.clone(),
            ),
            (2, 1, touched, entry.freshness.stamps.clone()),
            "{CASE}: `{}`'s amend sets the baseline to the counters, keeps the stamps, and \
             touches it only if it is a run's",
            entry.subject
        );
    }
    let mut listed = memory_list(CASE, store, ids::PROJECT_HTUI, None).await;
    listed.retain(|row| row.id == ran.id || row.id == person.id);
    assert!(
        listed
            .iter()
            .all(|row| (row.freshness.baseline.shown, row.freshness.baseline.failed) == (2, 1)),
        "{CASE}: the baselines read back: {listed:?}"
    );
}

/// MOD-164 D4: a capture step writes at most [`MEMORY_RUN_WRITE_CAP`] entries, counted over every
/// entry naming the step (a superseded one included). Past it the write answers `CapReached` and
/// writes nothing, before the subject is looked at; another capture step has a cap of its own.
pub(super) async fn run_memory_stops_at_the_write_cap<S: WriteStore>(store: &S) {
    const CASE: &str = "run_memory_stops_at_the_write_cap";
    let a = Uuid::now_v7();
    let (run, _, step) = capture_step(CASE, store, a).await;

    for (subject, body) in [("One", "First."), ("Two", "Second.")] {
        run_memory_created(
            CASE,
            store
                .write_run_memory(
                    StepFence::Lease(a),
                    step,
                    run_memory_new(CASE, step, subject, body),
                )
                .await
                .expect(CASE),
        );
    }
    let third = store
        .write_run_memory(
            StepFence::Lease(a),
            step,
            run_memory_new(CASE, step, "one", "First, restated."),
        )
        .await
        .expect(CASE);
    assert!(
        matches!(third, RunMemoryWrite::Superseded { .. }),
        "{CASE}: the third write supersedes the first, got {third:?}"
    );
    let before = memory_list(CASE, store, ids::PROJECT_HTUI, None).await;
    assert_eq!(before.len(), 3, "{CASE}: three entries name the step");

    for (subject, body) in [("Four", "Fourth."), ("Two", "Second, restated.")] {
        assert_eq!(
            store
                .write_run_memory(
                    StepFence::Lease(a),
                    step,
                    run_memory_new(CASE, step, subject, body),
                )
                .await
                .expect(CASE),
            RunMemoryWrite::CapReached {
                cap: MEMORY_RUN_WRITE_CAP
            },
            "{CASE}: `{subject}` is past the cap"
        );
    }
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        before,
        "{CASE}: the refused writes wrote nothing"
    );

    let retry = store.create_step(capture_row(run, 2)).await.expect(CASE).id;
    let fourth = run_memory_created(
        CASE,
        store
            .write_run_memory(
                StepFence::Lease(a),
                retry,
                run_memory_new(CASE, retry, "Four", "Fourth."),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        fourth.provenance.and_then(|stamp| stamp.step_id),
        Some(retry),
        "{CASE}: another capture step writes under a cap of its own"
    );
}

/// MOD-164 D4: only a `stage` row keyed `capture` writes memory. An ordinary step and another
/// stage are refused with [`MEMORY_NEEDS_A_CAPTURE_STEP`], and nothing is written.
pub(super) async fn run_memory_refuses_a_step_that_is_not_capture<S: WriteStore>(store: &S) {
    const CASE: &str = "run_memory_refuses_a_step_that_is_not_capture";
    let a = Uuid::now_v7();
    let (run, ordinary, _) = capture_step(CASE, store, a).await;
    let collect = store
        .create_step(role_step(run, -1, StepRole::Stage, None, Some("collect")))
        .await
        .expect(CASE)
        .id;

    for (step, what) in [
        (ordinary, "an ordinary step"),
        (collect, "the collect stage"),
    ] {
        let refused = store
            .write_run_memory(
                StepFence::Lease(a),
                step,
                run_memory_new(CASE, step, "Linker", "Install cc."),
            )
            .await;
        assert!(
            matches!(&refused, Err(StoreError::Constraint(code)) if code == MEMORY_NEEDS_A_CAPTURE_STEP),
            "{CASE}: {what} is refused with the code word, got {refused:?}"
        );
    }
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        Vec::new(),
        "{CASE}: no refusal wrote an entry"
    );
}

/// MOD-164 D4: a capture write is fenced like `write_step_document`: an unknown step is
/// `NotFound`, an unleased or a stranger's fence is `Fenced`, and so is the old owner's after
/// another took the run. Nothing is written until the new owner writes.
pub(super) async fn run_memory_refuses_a_lost_fence<S: WriteStore>(store: &S) {
    const CASE: &str = "run_memory_refuses_a_lost_fence";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let (run, _, step) = capture_step(CASE, store, a).await;

    let unknown = StepId::new();
    let missing = store
        .write_run_memory(
            StepFence::Lease(a),
            unknown,
            run_memory_new(CASE, step, "Linker", "Install cc."),
        )
        .await;
    assert!(
        matches!(&missing, Err(StoreError::NotFound { entity: "run_step", id }) if *id == unknown.to_string()),
        "{CASE}: an unknown step is NotFound, got {missing:?}"
    );
    for fence in [StepFence::Unleased, StepFence::Lease(b)] {
        let refused = store
            .write_run_memory(
                fence,
                step,
                run_memory_new(CASE, step, "Linker", "Install cc."),
            )
            .await;
        assert!(
            matches!(refused, Err(StoreError::Fenced { step: s }) if s == step),
            "{CASE}: a write under {fence:?} on A's run is fenced, got {refused:?}"
        );
    }
    taken_by(CASE, store, run, a, b).await;
    let stale = store
        .write_run_memory(
            StepFence::Lease(a),
            step,
            run_memory_new(CASE, step, "Linker", "Install cc."),
        )
        .await;
    assert!(
        matches!(stale, Err(StoreError::Fenced { step: s }) if s == step),
        "{CASE}: A's write after B took the run is fenced, got {stale:?}"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        Vec::new(),
        "{CASE}: the fenced writes wrote nothing"
    );
    run_memory_created(
        CASE,
        store
            .write_run_memory(
                StepFence::Lease(b),
                step,
                run_memory_new(CASE, step, "Linker", "Install cc."),
            )
            .await
            .expect(CASE),
    );
}

/// MOD-164 D4 (review L4): a capture write rests on quotes of its own run. No citation, or a
/// citation naming a step of another run or no step, is refused with
/// [`MEMORY_EVIDENCE_OUTSIDE_THE_RUN`] and nothing is written. The check comes after the
/// capture-step check and before the cap.
pub(super) async fn run_memory_refuses_evidence_outside_the_run<S: WriteStore>(store: &S) {
    const CASE: &str = "run_memory_refuses_evidence_outside_the_run";
    let a = Uuid::now_v7();
    let (_, ordinary, step) = capture_step(CASE, store, a).await;
    let other = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_CLEAN_1, Vec::new()))
        .await
        .expect(CASE)
        .id;
    let stranger = store
        .create_step(new_run_step(other, 0, 1, 0))
        .await
        .expect(CASE)
        .id;
    let citing = |cited: Vec<StepId>| {
        let mut new = run_memory_new(CASE, step, "Linker", "Install cc.");
        new.evidence.citations = cited
            .into_iter()
            .map(|step_id| MemoryCitation {
                step_id,
                quote: "error: linker `cc` not found".to_owned(),
            })
            .collect();
        new
    };
    let outside = |refused: &Result<RunMemoryWrite, StoreError>| matches!(refused, Err(StoreError::Constraint(code)) if code == MEMORY_EVIDENCE_OUTSIDE_THE_RUN);

    let not_capture = store
        .write_run_memory(StepFence::Lease(a), ordinary, citing(Vec::new()))
        .await;
    assert!(
        matches!(&not_capture, Err(StoreError::Constraint(code)) if code == MEMORY_NEEDS_A_CAPTURE_STEP),
        "{CASE}: the capture-step check comes first, got {not_capture:?}"
    );
    for (cited, what) in [
        (Vec::new(), "no citation"),
        (vec![step, stranger], "a step of another run"),
        (vec![StepId::new(), ordinary], "no step"),
    ] {
        let refused = store
            .write_run_memory(StepFence::Lease(a), step, citing(cited))
            .await;
        assert!(
            outside(&refused),
            "{CASE}: {what} is refused with the code word, got {refused:?}"
        );
    }
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        Vec::new(),
        "{CASE}: no refusal wrote an entry"
    );

    for subject in ["One", "Two", "Three"] {
        run_memory_created(
            CASE,
            store
                .write_run_memory(
                    StepFence::Lease(a),
                    step,
                    run_memory_new(CASE, ordinary, subject, "Cited from the run's own step."),
                )
                .await
                .expect(CASE),
        );
    }
    let past_cap = store
        .write_run_memory(StepFence::Lease(a), step, citing(vec![stranger]))
        .await;
    assert!(
        outside(&past_cap),
        "{CASE}: the evidence is judged before the cap, got {past_cap:?}"
    );
}
