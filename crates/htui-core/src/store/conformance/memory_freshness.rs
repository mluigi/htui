//! MOD-166 M1: pins, stamps, flag, retire, reconfirm and facts.

use super::*;

// ---- MOD-166 M1: memory freshness verbs, pins and stamps (blueprint D3, D4) -------------------

/// The commit a capture pins its entry at.
pub(super) const PIN_COMMIT: &str = "89abcdef0123456789abcdef0123456789abcdef";

/// The commit a re-confirm moves a pin to.
pub(super) const PIN_COMMIT_LATER: &str = "fedcba9876543210fedcba9876543210fedcba98";

/// A repo named `name` in `project`, created through the trait (the fixture has none).
pub(super) async fn freshness_repo<S: WriteStore>(
    case: &str,
    store: &S,
    project: ProjectId,
    name: &str,
) -> RepoId {
    store
        .create_repo(new_repo(project, name, true))
        .await
        .expect(case)
        .id
}

/// [`run_memory_new`] pinned at [`PIN_COMMIT`] on `repo`'s `paths`.
pub(super) fn run_memory_pinned(
    case: &str,
    step: StepId,
    subject: &str,
    repo: RepoId,
    paths: &[&str],
) -> NewRunMemory {
    NewRunMemory {
        pin: Some(NewMemoryPin {
            repo_id: repo,
            commit: PIN_COMMIT.to_owned(),
            paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        }),
        ..run_memory_new(case, step, subject, "Pinned.")
    }
}

/// A run's entry written on `step` under `owner`'s lease, or a panic naming the case.
pub(super) async fn run_entry_on<S: WriteStore>(
    case: &str,
    store: &S,
    owner: Uuid,
    step: StepId,
    subject: &str,
) -> MemoryEntry {
    run_memory_created(
        case,
        store
            .write_run_memory(
                StepFence::Lease(owner),
                step,
                run_memory_new(case, step, subject, "Written by a run."),
            )
            .await
            .expect(case),
    )
}

/// The sweep's flag of `entry` at its version, on the fixture box, or a panic naming the case.
pub(super) async fn flag_entry<S: WriteStore>(
    case: &str,
    store: &S,
    entry: &MemoryEntry,
    reason: SuspectReason,
    at: DateTime<Utc>,
) -> MemoryEntry {
    memory_updated(
        case,
        store
            .flag_memory_suspect(entry.id, entry.version, reason, Some(ids::BOX), at)
            .await
            .expect(case),
    )
}

/// A person's re-confirm by the fixture user on the fixture box.
pub(super) fn reconfirm_by_user(
    pin_commit: Option<&str>,
    box_id: Option<BoxId>,
) -> MemoryReconfirm {
    MemoryReconfirm {
        pin_commit: pin_commit.map(str::to_owned),
        author_id: ids::USER,
        box_id,
    }
}

/// Whether `outcome` is the `Constraint` refusal `code`.
pub(super) fn refused_by_code<T: core::fmt::Debug>(
    outcome: &Result<T, StoreError>,
    code: &str,
) -> bool {
    matches!(outcome, Err(StoreError::Constraint(found)) if found == code)
}

/// `(reason, author_id, box_id)` of an entry's newest revision.
pub(super) async fn newest_revision<S: ReadStore>(
    case: &str,
    store: &S,
    id: MemoryEntryId,
) -> (String, Option<UserId>, Option<BoxId>) {
    let history = memory_history(case, store, id).await;
    let newest = history
        .last()
        .unwrap_or_else(|| panic!("{case}: {id} has a revision"));
    (newest.reason.clone(), newest.author_id, newest.box_id)
}

/// MOD-166 D4 step 3a: a capture write with a pin stores it as asked, its repo, commit and
/// paths, and the run's lease box as the pin's box, taken from the rows. A write without one
/// stays unpinned.
pub(super) async fn run_memory_pins_paths_at_the_given_commit<S: WriteStore>(store: &S) {
    const CASE: &str = "run_memory_pins_paths_at_the_given_commit";
    let repo = freshness_repo(CASE, store, ids::PROJECT_HTUI, "core").await;
    let a = Uuid::now_v7();
    let (_, _, step) = capture_step(CASE, store, a).await;

    let pinned = run_memory_created(
        CASE,
        store
            .write_run_memory(
                StepFence::Lease(a),
                step,
                run_memory_pinned(CASE, step, "Pinned", repo, &["src/lib.rs", "docs/a b.md"]),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        pinned.freshness.pin,
        Some(MemoryPin {
            repo_id: Some(repo),
            commit: PIN_COMMIT.to_owned(),
            paths: vec!["src/lib.rs".to_owned(), "docs/a b.md".to_owned()],
            box_id: Some(ids::BOX),
        }),
        "{CASE}: the pin is stored as asked, its box the run's lease box"
    );
    assert_eq!(
        (
            pinned.state,
            pinned.freshness.stamps.is_empty(),
            pinned.freshness.suspect
        ),
        (MemoryState::Active, true, None),
        "{CASE}: a pin alone stamps nothing and doubts nothing"
    );

    let unpinned = run_entry_on(CASE, store, a, step, "Unpinned").await;
    assert_eq!(
        unpinned.freshness.pin, None,
        "{CASE}: a write without a pin stays unpinned"
    );
    let mut listed = memory_list(CASE, store, ids::PROJECT_HTUI, None).await;
    listed.sort_by_key(|row| row.id);
    let mut expected = vec![pinned, unpinned];
    expected.sort_by_key(|row| row.id);
    assert_eq!(listed, expected, "{CASE}: the store reads both back");
}

/// MOD-166 D4 step 3a: a pin with an empty commit, no path, too many paths, a repeated path, or
/// a path `normalise_pin_path` refuses (a `.` segment among them) or changes is
/// `MEMORY_PIN_REFUSED`; a repo outside the run's
/// project (another project's, or none) is `MEMORY_PIN_OUTSIDE_THE_PROJECT`, judged after the
/// shape. Both come after the evidence check and before the cap, and write nothing.
pub(super) async fn run_memory_refuses_a_bad_pin<S: WriteStore>(store: &S) {
    const CASE: &str = "run_memory_refuses_a_bad_pin";
    let repo = freshness_repo(CASE, store, ids::PROJECT_HTUI, "core").await;
    let elsewhere = freshness_repo(CASE, store, ids::PROJECT_AGY, "elsewhere").await;
    let a = Uuid::now_v7();
    let (_, ordinary, step) = capture_step(CASE, store, a).await;

    let six = ["a", "b", "c", "d", "e", "f"];
    let bad_paths: [&[&str]; 12] = [
        &[],
        &six,
        &["."],
        &["src/./lib.rs"],
        &["src/lib.rs", "docs/a.md", "src/lib.rs"],
        &["a", "a"],
        &["./src/lib.rs"],
        &["/etc/passwd"],
        &["src/../lib.rs"],
        &["src\\lib.rs"],
        &["src//lib.rs"],
        &[" src/lib.rs"],
    ];
    for paths in bad_paths {
        let refused = store
            .write_run_memory(
                StepFence::Lease(a),
                step,
                run_memory_pinned(CASE, step, "Bad pin", repo, paths),
            )
            .await;
        assert!(
            refused_by_code(&refused, MEMORY_PIN_REFUSED),
            "{CASE}: the paths {paths:?} are refused, got {refused:?}"
        );
    }
    let mut no_commit = run_memory_pinned(CASE, step, "Bad pin", repo, &["src/lib.rs"]);
    if let Some(pin) = no_commit.pin.as_mut() {
        pin.commit = "  ".to_owned();
    }
    let refused = store
        .write_run_memory(StepFence::Lease(a), step, no_commit)
        .await;
    assert!(
        refused_by_code(&refused, MEMORY_PIN_REFUSED),
        "{CASE}: a blank commit is refused, got {refused:?}"
    );

    for outside in [elsewhere, RepoId::new()] {
        let refused = store
            .write_run_memory(
                StepFence::Lease(a),
                step,
                run_memory_pinned(CASE, step, "Bad pin", outside, &["src/lib.rs"]),
            )
            .await;
        assert!(
            refused_by_code(&refused, MEMORY_PIN_OUTSIDE_THE_PROJECT),
            "{CASE}: repo {outside} is not the run's project's, got {refused:?}"
        );
    }
    let both = store
        .write_run_memory(
            StepFence::Lease(a),
            step,
            run_memory_pinned(CASE, step, "Bad pin", elsewhere, &[]),
        )
        .await;
    assert!(
        refused_by_code(&both, MEMORY_PIN_REFUSED),
        "{CASE}: the pin's shape is judged before its repo, got {both:?}"
    );

    let mut foreign = run_memory_pinned(CASE, step, "Bad pin", elsewhere, &[]);
    foreign.evidence.citations[0].step_id = StepId::new();
    let evidence_first = store
        .write_run_memory(StepFence::Lease(a), step, foreign)
        .await;
    assert!(
        refused_by_code(&evidence_first, MEMORY_EVIDENCE_OUTSIDE_THE_RUN),
        "{CASE}: the evidence is judged before the pin, got {evidence_first:?}"
    );
    let not_capture = store
        .write_run_memory(
            StepFence::Lease(a),
            ordinary,
            run_memory_pinned(CASE, ordinary, "Bad pin", elsewhere, &[]),
        )
        .await;
    assert!(
        refused_by_code(&not_capture, MEMORY_NEEDS_A_CAPTURE_STEP),
        "{CASE}: the capture stage is judged before the pin, got {not_capture:?}"
    );
    assert!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None)
            .await
            .is_empty(),
        "{CASE}: no refusal wrote an entry"
    );

    for subject in ["One", "Two", "Three"] {
        run_entry_on(CASE, store, a, step, subject).await;
    }
    let past_cap = store
        .write_run_memory(
            StepFence::Lease(a),
            step,
            run_memory_pinned(CASE, step, "Four", elsewhere, &["src/lib.rs"]),
        )
        .await;
    assert!(
        refused_by_code(&past_cap, MEMORY_PIN_OUTSIDE_THE_PROJECT),
        "{CASE}: the pin is judged before the cap, got {past_cap:?}"
    );
}

/// MOD-166 D4 step 3b: a capture write stamps the requirement keys the run's item cites live,
/// at each requirement's current version, in the order the write names them. An uncited key, a
/// key whose citation is tombstoned, a key no requirement has and a repeated key are dropped
/// silently; a requirement cited under two kinds is stamped once.
pub(super) async fn run_memory_stamps_only_requirements_the_item_cites<S: WriteStore>(store: &S) {
    const CASE: &str = "run_memory_stamps_only_requirements_the_item_cites";
    let ent_1 = requirement_row(CASE, store, ids::REQ_ENT_1).await;
    let ent_2 = requirement_row(CASE, store, ids::REQ_ENT_2).await;
    let sto_1 = requirement_row(CASE, store, ids::REQ_STO_1).await;
    for (requirement, kind) in [
        (ids::REQ_STO_1, CitationKind::Addresses),
        (ids::REQ_STO_1, CitationKind::Amends),
        (ids::REQ_ENT_1, CitationKind::Addresses),
        (ids::REQ_ENT_2, CitationKind::Addresses),
    ] {
        store
            .cite(ids::HTUI_ANA_2, requirement, kind, None)
            .await
            .expect(CASE);
    }
    store
        .uncite(ids::HTUI_ANA_2, ids::REQ_ENT_2, CitationKind::Addresses)
        .await
        .expect(CASE);
    let a = Uuid::now_v7();
    let (_, _, step) = capture_step(CASE, store, a).await;

    let written = run_memory_created(
        CASE,
        store
            .write_run_memory(
                StepFence::Lease(a),
                step,
                NewRunMemory {
                    requirements: vec![
                        sto_1.key.clone(),
                        "R-NOPE-9".to_owned(),
                        ent_2.key.clone(),
                        ent_1.key.clone(),
                        sto_1.key.clone(),
                    ],
                    ..run_memory_new(CASE, step, "Stamped", "Rests on two requirements.")
                },
            )
            .await
            .expect(CASE),
    );
    let stamp = |row: &Requirement| RequirementStamp {
        requirement_id: row.id,
        key: row.key.clone(),
        version: row.version,
    };
    assert_eq!(
        written.freshness.stamps,
        vec![stamp(&sto_1), stamp(&ent_1)],
        "{CASE}: the cited keys, once each, in the order named, at their current versions"
    );
    let unstamped = run_entry_on(CASE, store, a, step, "Unstamped").await;
    assert!(
        unstamped.freshness.stamps.is_empty(),
        "{CASE}: a write naming no key stamps nothing"
    );
    let listed = memory_list(CASE, store, ids::PROJECT_HTUI, None)
        .await
        .into_iter()
        .find(|row| row.id == written.id)
        .unwrap_or_else(|| panic!("{CASE}: the stamped entry is listed"));
    assert_eq!(listed, written, "{CASE}: the stamps read back");
}

/// MOD-166 D4: `requirement_versions` answers each known id's current version and leaves an
/// unknown id out; an empty ask answers an empty map.
pub(super) async fn requirement_versions_answers_known_ids_only<S: WriteStore>(store: &S) {
    const CASE: &str = "requirement_versions_answers_known_ids_only";
    let ent_1 = requirement_row(CASE, store, ids::REQ_ENT_1).await;
    let sto_1 = requirement_row(CASE, store, ids::REQ_STO_1).await;
    assert_eq!(
        store
            .requirement_versions(&[ids::REQ_ENT_1, RequirementId::new(), ids::REQ_STO_1])
            .await
            .expect(CASE),
        [
            (ids::REQ_ENT_1, ent_1.version),
            (ids::REQ_STO_1, sto_1.version)
        ]
        .into(),
        "{CASE}: the known ids at their versions, the unknown one absent"
    );
    assert!(
        store
            .requirement_versions(&[])
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: nothing asked, nothing answered"
    );
    let amended = requirement_updated(
        CASE,
        store
            .amend_requirement(
                ids::REQ_STO_1,
                sto_1.version,
                body_patch("Postgres is the only source of truth."),
                ids::HTUI_FEAT_3,
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        store
            .requirement_versions(&[ids::REQ_STO_1, ids::REQ_STO_1])
            .await
            .expect(CASE),
        [(ids::REQ_STO_1, amended.version)].into(),
        "{CASE}: an amend moves the answer, and a repeated id answers once"
    );
}

/// MOD-166 D4: the sweep's flag is compare-and-set. `active → suspect`, `version + 1`, the
/// reason and `at` recorded, the text and `confirmed_at` kept, and a revision `suspect_<reason>`
/// with no author on the given box. A stale token diverges; an unknown entry is NotFound; a
/// closed one is `memory_entry_closed`; a box that names no row is refused.
pub(super) async fn memory_flag_suspect_is_cas_and_records_why_and_since<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_flag_suspect_is_cas_and_records_why_and_since";
    let at = seam_clock();
    let person = memory_create(CASE, store, ids::PROJECT_HTUI, "Flagged", "Doubted.").await;
    let flagged = flag_entry(CASE, store, &person, SuspectReason::Usage, at).await;
    assert_eq!(
        (
            flagged.state,
            flagged.version,
            flagged.freshness.suspect,
            flagged.confirmed_at,
            flagged.body.as_str(),
            flagged.freshness.person_touched,
        ),
        (
            MemoryState::Suspect,
            2,
            Some(MemorySuspicion {
                reason: SuspectReason::Usage,
                since: at,
            }),
            person.confirmed_at,
            person.body.as_str(),
            false,
        ),
        "{CASE}: suspect at version 2, why and since recorded, the rest kept"
    );
    assert_eq!(
        newest_revision(CASE, store, person.id).await,
        ("suspect_usage".to_owned(), None, Some(ids::BOX)),
        "{CASE}: the sweep's revision has no author"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![flagged.clone()],
        "{CASE}: the head reads back as returned"
    );

    let history = memory_history(CASE, store, person.id).await;
    assert_eq!(
        store
            .flag_memory_suspect(person.id, 1, SuspectReason::Pin, None, at)
            .await
            .expect(CASE),
        MemoryUpdate::Diverged {
            head: flagged.clone(),
            ancestor: history[0].clone(),
        },
        "{CASE}: a stale token answers the head and the revision it read"
    );

    let a = Uuid::now_v7();
    let (_, _, step) = capture_step(CASE, store, a).await;
    for (subject, reason, revision) in [
        ("By pin", SuspectReason::Pin, "suspect_pin"),
        (
            "By requirement",
            SuspectReason::Requirement,
            "suspect_requirement",
        ),
    ] {
        let run = run_entry_on(CASE, store, a, step, subject).await;
        let moved = memory_updated(
            CASE,
            store
                .flag_memory_suspect(run.id, 1, reason, None, at)
                .await
                .expect(CASE),
        );
        assert_eq!(
            (moved.state, moved.freshness.suspect.map(|why| why.reason)),
            (MemoryState::Suspect, Some(reason)),
            "{CASE}: a run's entry is flagged {reason}"
        );
        assert_eq!(
            newest_revision(CASE, store, run.id).await,
            (revision.to_owned(), None, None),
            "{CASE}: the revision names the reason, with no author and no box"
        );
    }

    let other = memory_create(CASE, store, ids::PROJECT_HTUI, "Other", "Kept.").await;
    let ghost_box = store
        .flag_memory_suspect(other.id, 1, SuspectReason::Usage, Some(BoxId::new()), at)
        .await;
    assert!(
        matches!(ghost_box, Err(StoreError::Constraint(_))),
        "{CASE}: a box that names no row is refused, got {ghost_box:?}"
    );
    let unknown = MemoryEntryId::new();
    assert_eq!(
        store
            .flag_memory_suspect(unknown, 1, SuspectReason::Usage, None, at)
            .await,
        Err(StoreError::NotFound {
            entity: "memory_entry",
            id: unknown.to_string(),
        }),
        "{CASE}: an unknown entry is NotFound"
    );
    let retired = memory_updated(
        CASE,
        store
            .retire_memory_entry(other.id, 1, ids::USER, None)
            .await
            .expect(CASE),
    );
    assert_eq!(
        store
            .flag_memory_suspect(other.id, 2, SuspectReason::Usage, None, at)
            .await,
        Err(StoreError::Constraint(memory_entry_closed(
            other.id,
            MemoryState::Retired
        ))),
        "{CASE}: a closed entry is refused"
    );
    assert_eq!(
        memory_history(CASE, store, other.id).await.len(),
        2,
        "{CASE}: no refusal wrote a revision"
    );
    assert_eq!(retired.version, 2, "{CASE}: the retire landed");
}

/// MOD-166 D4: only an `active` entry is flagged. A `suspect` one is `MEMORY_ENTRY_NOT_ACTIVE`
/// and keeps its first suspicion; a closed one is `memory_entry_closed`, judged first.
pub(super) async fn memory_flag_refuses_an_entry_that_is_not_active<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_flag_refuses_an_entry_that_is_not_active";
    let at = seam_clock();
    let entry = memory_create(CASE, store, ids::PROJECT_HTUI, "Once", "Flag me once.").await;
    let flagged = flag_entry(CASE, store, &entry, SuspectReason::Pin, at).await;

    let again = store
        .flag_memory_suspect(
            entry.id,
            2,
            SuspectReason::Usage,
            Some(ids::BOX),
            at + TimeDelta::hours(1),
        )
        .await;
    assert!(
        refused_by_code(&again, MEMORY_ENTRY_NOT_ACTIVE),
        "{CASE}: a suspect entry is not flagged again, got {again:?}"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![flagged],
        "{CASE}: the first suspicion stands"
    );
    assert_eq!(
        memory_history(CASE, store, entry.id).await.len(),
        2,
        "{CASE}: the refusal wrote no revision"
    );

    memory_updated(
        CASE,
        store
            .retire_memory_entry(entry.id, 2, ids::USER, None)
            .await
            .expect(CASE),
    );
    assert_eq!(
        store
            .flag_memory_suspect(entry.id, 3, SuspectReason::Usage, None, at)
            .await,
        Err(StoreError::Constraint(memory_entry_closed(
            entry.id,
            MemoryState::Retired
        ))),
        "{CASE}: a closed entry is refused as closed"
    );
}

/// MOD-166 D4, D5: a run's entry suspect for the whole period retires: `retired`,
/// `version + 1`, a revision `auto_retired` with no author, `confirmed_at` and the suspicion
/// kept for audit. Its subject is free again for the next capture.
pub(super) async fn memory_auto_retire_retires_an_overdue_run_entry<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_auto_retire_retires_an_overdue_run_entry";
    let since = seam_clock();
    let period = TimeDelta::days(30);
    let a = Uuid::now_v7();
    let (_, _, step) = capture_step(CASE, store, a).await;
    let entry = run_entry_on(CASE, store, a, step, "Overdue").await;
    let flagged = flag_entry(CASE, store, &entry, SuspectReason::Usage, since).await;

    let retired = memory_updated(
        CASE,
        store
            .auto_retire_memory(entry.id, 2, period, Some(ids::BOX), since + period)
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            retired.state,
            retired.version,
            retired.confirmed_at,
            retired.freshness.suspect,
            retired.body.as_str(),
        ),
        (
            MemoryState::Retired,
            3,
            entry.confirmed_at,
            flagged.freshness.suspect,
            entry.body.as_str(),
        ),
        "{CASE}: retired at the period's end, confirmed_at and the suspicion kept"
    );
    assert_eq!(
        newest_revision(CASE, store, entry.id).await,
        ("auto_retired".to_owned(), None, Some(ids::BOX)),
        "{CASE}: the sweep's revision has no author"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![retired],
        "{CASE}: the head reads back as returned"
    );
    let reused = run_entry_on(CASE, store, a, step, "OVERDUE").await;
    assert_eq!(
        reused.state,
        MemoryState::Active,
        "{CASE}: the retired subject is free for the next capture"
    );
}

/// MOD-166 D4, D5, Q4: the sweep never retires a person's entry, an active run entry, a run
/// entry a person trusted or touched, or one suspect for less than the period; each is
/// `MEMORY_NOT_AUTO_RETIRABLE` and writes nothing. A stale token diverges first.
pub(super) async fn memory_auto_retire_refuses_person_trusted_fresh_or_early<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "memory_auto_retire_refuses_person_trusted_fresh_or_early";
    let since = seam_clock();
    let period = TimeDelta::days(30);
    let late = since + period + TimeDelta::days(1);
    let a = Uuid::now_v7();
    let (run, _, step) = capture_step(CASE, store, a).await;
    let retry = store.create_step(capture_row(run, 2)).await.expect(CASE).id;

    let person = memory_create(CASE, store, ids::PROJECT_HTUI, "Person", "Theirs.").await;
    let person = flag_entry(CASE, store, &person, SuspectReason::Usage, since).await;
    let fresh = run_entry_on(CASE, store, a, step, "Fresh").await;
    let early = run_entry_on(CASE, store, a, step, "Early").await;
    let early = flag_entry(CASE, store, &early, SuspectReason::Pin, since).await;
    let trusted = run_entry_on(CASE, store, a, step, "Trusted").await;
    let trusted = memory_updated(
        CASE,
        store
            .set_memory_trusted(trusted.id, 1, true, ids::USER, None)
            .await
            .expect(CASE),
    );
    let trusted = flag_entry(CASE, store, &trusted, SuspectReason::Pin, since).await;
    let touched = run_entry_on(CASE, store, a, retry, "Touched").await;
    let touched = memory_updated(
        CASE,
        store
            .amend_memory_entry(touched.id, 1, memory_patch(CASE, None, Some("Amended.")))
            .await
            .expect(CASE),
    );
    let touched = flag_entry(CASE, store, &touched, SuspectReason::Pin, since).await;

    let before = memory_list(CASE, store, ids::PROJECT_HTUI, None).await;
    for (label, entry, at) in [
        ("a person's entry", &person, late),
        ("an active entry", &fresh, late),
        (
            "an early one",
            &early,
            since + period - TimeDelta::seconds(1),
        ),
        ("a trusted one", &trusted, late),
        ("a person-touched one", &touched, late),
    ] {
        let refused = store
            .auto_retire_memory(entry.id, entry.version, period, None, at)
            .await;
        assert!(
            refused_by_code(&refused, MEMORY_NOT_AUTO_RETIRABLE),
            "{CASE}: {label} is not auto-retired, got {refused:?}"
        );
    }
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        before,
        "{CASE}: no refusal wrote anything"
    );
    assert!(
        matches!(
            store
                .auto_retire_memory(person.id, 1, period, None, late)
                .await
                .expect(CASE),
            MemoryUpdate::Diverged { .. }
        ),
        "{CASE}: a stale token diverges before the rule is read"
    );
}

/// MOD-166 D4: a person's re-confirm of a suspect entry makes it active with no suspicion,
/// re-stamps every requirement at its current version, sets the usage baseline to the counters,
/// re-stamps `confirmed_at`, marks the entry person-touched and writes a `reconfirmed` revision
/// by its author. An active entry is re-confirmed too; a stale token diverges; a closed entry is
/// refused.
pub(super) async fn memory_reconfirm_clears_suspect_restamps_and_rebaselines<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "memory_reconfirm_clears_suspect_restamps_and_rebaselines";
    let ent_1 = requirement_row(CASE, store, ids::REQ_ENT_1).await;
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
    let a = Uuid::now_v7();
    let (run, _, step) = capture_step(CASE, store, a).await;
    let entry = run_memory_created(
        CASE,
        store
            .write_run_memory(
                StepFence::Lease(a),
                step,
                NewRunMemory {
                    requirements: vec![ent_1.key.clone(), sto_1.key.clone()],
                    ..run_memory_new(CASE, step, "Reconfirmed", "Rests on two requirements.")
                },
            )
            .await
            .expect(CASE),
    );
    let trim = trim_showing(&[shown_row(entry.id)]);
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
    let ent_1 = requirement_updated(
        CASE,
        store
            .amend_requirement(
                ids::REQ_ENT_1,
                ent_1.version,
                body_patch("Every item has a stable key."),
                ids::HTUI_FEAT_3,
            )
            .await
            .expect(CASE),
    );
    let flagged = flag_entry(
        CASE,
        store,
        &entry,
        SuspectReason::Requirement,
        seam_clock(),
    )
    .await;

    let reconfirmed = memory_updated(
        CASE,
        store
            .reconfirm_memory_entry(entry.id, 2, reconfirm_by_user(None, Some(ids::BOX)))
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            reconfirmed.state,
            reconfirmed.version,
            reconfirmed.freshness.suspect,
            reconfirmed.freshness.person_touched,
            reconfirmed.freshness.trusted,
            reconfirmed.freshness.pin.clone(),
        ),
        (MemoryState::Active, 3, None, true, false, None),
        "{CASE}: active again, the suspicion cleared, person-touched"
    );
    assert_eq!(
        reconfirmed.freshness.stamps,
        vec![
            RequirementStamp {
                requirement_id: ent_1.id,
                key: ent_1.key.clone(),
                version: ent_1.version,
            },
            RequirementStamp {
                requirement_id: sto_1.id,
                key: sto_1.key.clone(),
                version: sto_1.version,
            },
        ],
        "{CASE}: each stamp moved to its requirement's current version, in order"
    );
    assert_eq!(
        (reconfirmed.usage, reconfirmed.freshness.baseline),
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
        "{CASE}: the baseline is the counters now (done has no baseline)"
    );
    assert!(
        reconfirmed.confirmed_at > flagged.confirmed_at,
        "{CASE}: a re-confirm re-stamps confirmed_at"
    );
    assert_eq!(
        newest_revision(CASE, store, entry.id).await,
        ("reconfirmed".to_owned(), Some(ids::USER), Some(ids::BOX)),
        "{CASE}: the revision names the person"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![reconfirmed.clone()],
        "{CASE}: the head reads back as returned"
    );

    let history = memory_history(CASE, store, entry.id).await;
    assert_eq!(
        store
            .reconfirm_memory_entry(entry.id, 2, reconfirm_by_user(None, None))
            .await
            .expect(CASE),
        MemoryUpdate::Diverged {
            head: reconfirmed.clone(),
            ancestor: history[1].clone(),
        },
        "{CASE}: a stale token diverges"
    );
    let again = memory_updated(
        CASE,
        store
            .reconfirm_memory_entry(entry.id, 3, reconfirm_by_user(None, None))
            .await
            .expect(CASE),
    );
    assert_eq!(
        (again.state, again.version, again.freshness.stamps.len()),
        (MemoryState::Active, 4, 2),
        "{CASE}: an active entry is re-confirmed as well"
    );
    let ghost_author = store
        .reconfirm_memory_entry(
            entry.id,
            4,
            MemoryReconfirm {
                author_id: UserId::new(),
                ..reconfirm_by_user(None, None)
            },
        )
        .await;
    assert!(
        matches!(ghost_author, Err(StoreError::Constraint(_))),
        "{CASE}: an author that names no row is refused, got {ghost_author:?}"
    );
    memory_updated(
        CASE,
        store
            .retire_memory_entry(entry.id, 4, ids::USER, None)
            .await
            .expect(CASE),
    );
    assert_eq!(
        store
            .reconfirm_memory_entry(entry.id, 5, reconfirm_by_user(None, None))
            .await,
        Err(StoreError::Constraint(memory_entry_closed(
            entry.id,
            MemoryState::Retired
        ))),
        "{CASE}: a closed entry is refused"
    );
}

/// MOD-166 D4: a re-confirm with a commit moves a pinned entry's commit and sets the pin's box
/// to the caller's, leaving the repo and paths; without one the pin stays whole. On an unpinned
/// entry a commit is `MEMORY_ENTRY_HAS_NO_PIN` and writes nothing.
pub(super) async fn memory_reconfirm_moves_the_pin_and_refuses_one_without_a_pin<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "memory_reconfirm_moves_the_pin_and_refuses_one_without_a_pin";
    let repo = freshness_repo(CASE, store, ids::PROJECT_HTUI, "core").await;
    let a = Uuid::now_v7();
    let (_, _, step) = capture_step(CASE, store, a).await;
    let pinned = run_memory_created(
        CASE,
        store
            .write_run_memory(
                StepFence::Lease(a),
                step,
                run_memory_pinned(CASE, step, "Pinned", repo, &["src/lib.rs"]),
            )
            .await
            .expect(CASE),
    );
    let flagged = flag_entry(CASE, store, &pinned, SuspectReason::Pin, seam_clock()).await;

    let moved = memory_updated(
        CASE,
        store
            .reconfirm_memory_entry(
                pinned.id,
                flagged.version,
                reconfirm_by_user(Some(PIN_COMMIT_LATER), None),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (moved.state, moved.freshness.pin.clone()),
        (
            MemoryState::Active,
            Some(MemoryPin {
                repo_id: Some(repo),
                commit: PIN_COMMIT_LATER.to_owned(),
                paths: vec!["src/lib.rs".to_owned()],
                box_id: None,
            })
        ),
        "{CASE}: the commit moved, the box is the caller's, repo and paths stay"
    );
    let back = memory_updated(
        CASE,
        store
            .reconfirm_memory_entry(
                pinned.id,
                moved.version,
                reconfirm_by_user(Some(PIN_COMMIT), Some(ids::BOX)),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        back.freshness.pin, pinned.freshness.pin,
        "{CASE}: moved back on the fixture box"
    );
    let kept = memory_updated(
        CASE,
        store
            .reconfirm_memory_entry(pinned.id, back.version, reconfirm_by_user(None, None))
            .await
            .expect(CASE),
    );
    assert_eq!(
        kept.freshness.pin, back.freshness.pin,
        "{CASE}: no commit leaves the pin, its box included"
    );

    let bare = run_entry_on(CASE, store, a, step, "Bare").await;
    let refused = store
        .reconfirm_memory_entry(
            bare.id,
            1,
            reconfirm_by_user(Some(PIN_COMMIT), Some(ids::BOX)),
        )
        .await;
    assert!(
        refused_by_code(&refused, MEMORY_ENTRY_HAS_NO_PIN),
        "{CASE}: an unpinned entry has no pin to move, got {refused:?}"
    );
    assert_eq!(
        memory_history(CASE, store, bare.id).await.len(),
        1,
        "{CASE}: the refusal wrote nothing"
    );
    let plain = memory_updated(
        CASE,
        store
            .reconfirm_memory_entry(bare.id, 1, reconfirm_by_user(None, None))
            .await
            .expect(CASE),
    );
    assert_eq!(
        (plain.version, plain.freshness.pin),
        (2, None),
        "{CASE}: without a commit an unpinned entry is re-confirmed"
    );
}

/// MOD-166 M3 D3: the fixture user's facts write for `entry` at `version` on `box_id`.
pub(super) async fn set_facts<S: WriteStore>(
    store: &S,
    entry: MemoryEntryId,
    version: i32,
    pin: MemoryPinChange,
    keys: &[&str],
    box_id: Option<BoxId>,
) -> Result<MemoryUpdate, StoreError> {
    store
        .set_memory_facts(
            entry,
            version,
            MemoryFacts {
                pin,
                requirement_keys: keys.iter().map(|key| (*key).to_owned()).collect(),
            },
            ids::USER,
            box_id,
        )
        .await
}

/// A person's pin at [`PIN_COMMIT`] on `repo`'s `paths`.
pub(super) fn person_pin(repo: RepoId, paths: &[&str]) -> NewMemoryPin {
    NewMemoryPin {
        repo_id: repo,
        commit: PIN_COMMIT.to_owned(),
        paths: paths.iter().map(|path| (*path).to_owned()).collect(),
    }
}

/// MOD-166 M3 D3: a person's facts **replace** the pin (its commit trimmed, its box the call's)
/// and the stamps (each key trimmed, a repeat dropped, in order, at its requirement's current id,
/// key and version; a withdrawn requirement stamps, and a key another project shares names the
/// entry's project's), `version + 1` and a `facts_set` revision by the person. The state, the
/// suspicion, the text, `confirmed_at`, the usage baseline and the marks stay; the suspect note
/// clears. Blank keys are dropped. A second write replaces rather than merges, and
/// `MemoryPinChange::Clear` with no keys clears both.
pub(super) async fn memory_set_facts_replaces_the_pin_and_stamps<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_set_facts_replaces_the_pin_and_stamps";
    let repo = freshness_repo(CASE, store, ids::PROJECT_HTUI, "core").await;
    let entry = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Facts",
        "A person wrote it.",
    )
    .await;
    // One run showed the entry, so its counters stand above the baseline the write must keep.
    showing_run(
        CASE,
        store,
        seam_clock(),
        &[(Some(trim_showing(&[shown_row(entry.id)])), StepStatus::Done)],
        RunStatus::Done,
    )
    .await;
    let flagged = flag_entry(CASE, store, &entry, SuspectReason::Pin, seam_clock()).await;
    let trusted = memory_updated(
        CASE,
        store
            .set_memory_trusted(entry.id, flagged.version, true, ids::USER, None)
            .await
            .expect(CASE),
    );
    let b = Uuid::now_v7();
    let (_, _, step) = revalidate_step(CASE, store, b).await;
    let declined = memory_updated(
        CASE,
        revalidate_entry(
            store,
            b,
            step,
            entry.id,
            trusted.version,
            MemoryRevalidation::Decline {
                note: revalidation_note(CASE, "A person should decide."),
            },
        )
        .await
        .expect(CASE),
    );
    assert_eq!(
        (
            declined.usage.shown,
            declined.freshness.baseline,
            declined.freshness.suspect_note.as_deref(),
        ),
        (
            1,
            MemoryBaseline::default(),
            Some("A person should decide.")
        ),
        "{CASE}: the counters above the baseline, and a note to clear"
    );

    let agy_area = store
        .create_requirement_area(new_area(ids::PROJECT_AGY, "ENT", 0))
        .await
        .expect(CASE);
    let agy_ent = store
        .mint_requirement(agy_area.id, new_requirement("Agy's own entity rule."))
        .await
        .expect(CASE);
    let ent_1 = requirement_row(CASE, store, ids::REQ_ENT_1).await;
    assert_eq!(agy_ent.key, ent_1.key, "{CASE}: two projects share the key");
    let ent_2 = requirement_updated(
        CASE,
        store
            .withdraw_requirement(
                ids::REQ_ENT_2,
                1,
                ids::HTUI_FEAT_3,
                ids::USER,
                Some(ids::BOX),
            )
            .await
            .expect(CASE),
    );
    let sto_1 = requirement_row(CASE, store, ids::REQ_STO_1).await;
    let stamp = |row: &Requirement| RequirementStamp {
        requirement_id: row.id,
        key: row.key.clone(),
        version: row.version,
    };

    let mut pin = person_pin(repo, &["src/lib.rs", "docs/a.md"]);
    pin.commit = format!("  {PIN_COMMIT}\n");
    let spaced = format!(" {} ", sto_1.key);
    let set = memory_updated(
        CASE,
        set_facts(
            store,
            entry.id,
            declined.version,
            MemoryPinChange::Set(pin),
            &[&spaced, "", &ent_2.key, "  ", &sto_1.key, &ent_1.key, "\t"],
            Some(ids::BOX),
        )
        .await
        .expect(CASE),
    );
    let expected = MemoryEntry {
        version: declined.version + 1,
        updated_at: set.updated_at,
        freshness: MemoryFreshness {
            suspect_note: None,
            pin: Some(MemoryPin {
                repo_id: Some(repo),
                commit: PIN_COMMIT.to_owned(),
                paths: vec!["src/lib.rs".to_owned(), "docs/a.md".to_owned()],
                box_id: Some(ids::BOX),
            }),
            stamps: vec![stamp(&sto_1), stamp(&ent_2), stamp(&ent_1)],
            ..declined.freshness.clone()
        },
        ..declined.clone()
    };
    assert_eq!(
        set, expected,
        "{CASE}: the pin and stamps replaced, the note cleared, everything else kept"
    );
    assert_eq!(
        (ent_2.state, stamp(&ent_2).version),
        (RequirementState::Withdrawn, 2),
        "{CASE}: the withdrawn requirement stamped at its current version"
    );
    assert_eq!(
        newest_revision(CASE, store, entry.id).await,
        ("facts_set".to_owned(), Some(ids::USER), Some(ids::BOX)),
        "{CASE}: a `facts_set` revision by the person on the box"
    );
    assert_eq!(
        memory_history(CASE, store, entry.id)
            .await
            .last()
            .map(|row| (row.version, row.state, row.body.clone())),
        Some((set.version, MemoryState::Suspect, set.body.clone())),
        "{CASE}: the revision records the kept state and text"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None)
            .await
            .into_iter()
            .find(|row| row.id == entry.id),
        Some(set.clone()),
        "{CASE}: the head reads back as returned"
    );

    let replaced = memory_updated(
        CASE,
        set_facts(
            store,
            entry.id,
            set.version,
            MemoryPinChange::Set(person_pin(repo, &["Cargo.toml"])),
            &[&ent_1.key],
            None,
        )
        .await
        .expect(CASE),
    );
    assert_eq!(
        (
            replaced.version,
            replaced.freshness.pin.clone(),
            replaced.freshness.stamps.clone(),
        ),
        (
            set.version + 1,
            Some(MemoryPin {
                repo_id: Some(repo),
                commit: PIN_COMMIT.to_owned(),
                paths: vec!["Cargo.toml".to_owned()],
                box_id: None,
            }),
            vec![stamp(&ent_1)],
        ),
        "{CASE}: a second write replaces the pin and the stamps, never merges"
    );

    let cleared = memory_updated(
        CASE,
        set_facts(
            store,
            entry.id,
            replaced.version,
            MemoryPinChange::Clear,
            &[],
            None,
        )
        .await
        .expect(CASE),
    );
    assert_eq!(
        (
            cleared.version,
            cleared.freshness.pin.clone(),
            cleared.freshness.stamps.clone(),
            cleared.state,
            cleared.freshness.trusted,
            cleared.freshness.suspect,
        ),
        (
            replaced.version + 1,
            None,
            Vec::new(),
            MemoryState::Suspect,
            true,
            flagged.freshness.suspect,
        ),
        "{CASE}: no pin and no keys clear both, and nothing else moves"
    );
    assert_eq!(
        newest_revision(CASE, store, entry.id).await,
        ("facts_set".to_owned(), Some(ids::USER), None),
        "{CASE}: clearing writes a `facts_set` revision too"
    );
}

/// MOD-166 M3 R1a F1: `MemoryPinChange::Keep` leaves the pin's repo, commit, paths **and box**
/// exactly as stored while the stamps are replaced, `version + 1` and a `facts_set` revision, on a
/// pinned entry and on an unpinned one (which stays unpinned). The kept pin is not looked at: a
/// write on another box keeps the pin's box.
pub(super) async fn memory_set_facts_keep_leaves_the_pin<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_set_facts_keep_leaves_the_pin";
    let repo = freshness_repo(CASE, store, ids::PROJECT_HTUI, "core").await;
    let ent_1 = requirement_row(CASE, store, ids::REQ_ENT_1).await;
    let sto_1 = requirement_row(CASE, store, ids::REQ_STO_1).await;
    let stamp = |row: &Requirement| RequirementStamp {
        requirement_id: row.id,
        key: row.key.clone(),
        version: row.version,
    };

    let entry = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Pinned",
        "A person pinned it.",
    )
    .await;
    let pinned = memory_updated(
        CASE,
        set_facts(
            store,
            entry.id,
            entry.version,
            MemoryPinChange::Set(person_pin(repo, &["src/lib.rs", "docs/a.md"])),
            &[&ent_1.key],
            Some(ids::BOX),
        )
        .await
        .expect(CASE),
    );
    let pin = MemoryPin {
        repo_id: Some(repo),
        commit: PIN_COMMIT.to_owned(),
        paths: vec!["src/lib.rs".to_owned(), "docs/a.md".to_owned()],
        box_id: Some(ids::BOX),
    };
    assert_eq!(
        pinned.freshness.pin.as_ref(),
        Some(&pin),
        "{CASE}: the entry is pinned on the fixture box"
    );
    for (n, keys) in [&[sto_1.key.as_str()][..], &[][..]].into_iter().enumerate() {
        let head = memory_list(CASE, store, ids::PROJECT_HTUI, None)
            .await
            .into_iter()
            .find(|row| row.id == entry.id)
            .unwrap_or_else(|| panic!("{CASE}: the entry is listed"));
        let kept = memory_updated(
            CASE,
            set_facts(
                store,
                entry.id,
                head.version,
                MemoryPinChange::Keep,
                keys,
                None,
            )
            .await
            .expect(CASE),
        );
        let stamps = if n == 0 {
            vec![stamp(&sto_1)]
        } else {
            Vec::new()
        };
        assert_eq!(
            kept,
            MemoryEntry {
                version: head.version + 1,
                updated_at: kept.updated_at,
                freshness: MemoryFreshness {
                    stamps,
                    ..head.freshness.clone()
                },
                ..head.clone()
            },
            "{CASE}: write {n} keeps the pin (box included) and replaces the stamps"
        );
        assert_eq!(
            kept.freshness.pin.as_ref(),
            Some(&pin),
            "{CASE}: write {n} on no box keeps the pin's box"
        );
        assert_eq!(
            newest_revision(CASE, store, entry.id).await,
            ("facts_set".to_owned(), Some(ids::USER), None),
            "{CASE}: write {n} is a `facts_set` revision"
        );
        assert_eq!(
            memory_list(CASE, store, ids::PROJECT_HTUI, None)
                .await
                .into_iter()
                .find(|row| row.id == entry.id),
            Some(kept),
            "{CASE}: write {n} reads back as returned"
        );
    }

    let bare = memory_create(CASE, store, ids::PROJECT_HTUI, "Bare", "Never pinned.").await;
    let kept = memory_updated(
        CASE,
        set_facts(
            store,
            bare.id,
            bare.version,
            MemoryPinChange::Keep,
            &[&ent_1.key],
            Some(ids::BOX),
        )
        .await
        .expect(CASE),
    );
    assert_eq!(
        kept,
        MemoryEntry {
            version: bare.version + 1,
            updated_at: kept.updated_at,
            freshness: MemoryFreshness {
                stamps: vec![stamp(&ent_1)],
                ..bare.freshness.clone()
            },
            ..bare.clone()
        },
        "{CASE}: an unpinned entry kept stays unpinned; the stamps are set"
    );
    assert_eq!(
        (
            kept.freshness.pin,
            newest_revision(CASE, store, bare.id).await
        ),
        (
            None,
            ("facts_set".to_owned(), Some(ids::USER), Some(ids::BOX))
        ),
        "{CASE}: no pin appears, and the write is a `facts_set` revision"
    );
}

/// MOD-166 M3 D3: the facts write is refused in the order NotFound, divergence, closed, a run's
/// entry (`MEMORY_FACTS_PERSON_ONLY`), the pin's shape (`MEMORY_PIN_REFUSED`), its repo
/// (`MEMORY_PIN_OUTSIDE_THE_PROJECT`), too many distinct keys, the first unknown key (another
/// project's included, named in the text), author, box; no refusal writes.
pub(super) async fn memory_set_facts_refuses_in_order<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_set_facts_refuses_in_order";
    let repo = freshness_repo(CASE, store, ids::PROJECT_HTUI, "core").await;
    let elsewhere = freshness_repo(CASE, store, ids::PROJECT_AGY, "elsewhere").await;
    let agy_area = store
        .create_requirement_area(new_area(ids::PROJECT_AGY, "AGY", 0))
        .await
        .expect(CASE);
    let agy_only = store
        .mint_requirement(agy_area.id, new_requirement("Agy's own rule."))
        .await
        .expect(CASE);
    let ent_1 = requirement_row(CASE, store, ids::REQ_ENT_1).await;
    let entry = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Facts",
        "A person wrote it.",
    )
    .await;
    let good = || MemoryPinChange::Set(person_pin(repo, &["src/lib.rs"]));

    let ghost = MemoryEntryId::new();
    assert_eq!(
        set_facts(store, ghost, 1, good(), &[], None).await,
        Err(StoreError::NotFound {
            entity: "memory_entry",
            id: ghost.to_string(),
        }),
        "{CASE}: an unknown entry is NotFound"
    );
    let moved = memory_updated(
        CASE,
        store
            .set_memory_trusted(entry.id, 1, false, ids::USER, None)
            .await
            .expect(CASE),
    );
    let history = memory_history(CASE, store, entry.id).await;
    assert_eq!(
        set_facts(
            store,
            entry.id,
            1,
            MemoryPinChange::Set(person_pin(repo, &[])),
            &["R-NOPE-9"],
            None
        )
        .await
        .expect(CASE),
        MemoryUpdate::Diverged {
            head: moved.clone(),
            ancestor: history[0].clone(),
        },
        "{CASE}: a stale token diverges before any refusal"
    );
    let at = moved.version;

    let a = Uuid::now_v7();
    let (_, _, step) = capture_step(CASE, store, a).await;
    let run_entry = run_entry_on(CASE, store, a, step, "Run facts").await;
    for (pin, keys) in [
        (MemoryPinChange::Keep, &[][..]),
        (MemoryPinChange::Clear, &[][..]),
        (
            MemoryPinChange::Set(person_pin(repo, &[])),
            &["R-NOPE-9"][..],
        ),
    ] {
        let refused = set_facts(store, run_entry.id, run_entry.version, pin, keys, None).await;
        assert!(
            refused_by_code(&refused, MEMORY_FACTS_PERSON_ONLY),
            "{CASE}: a run's entry keeps its run's pin and keys, judged before them, got {refused:?}"
        );
    }
    let retired = memory_updated(
        CASE,
        store
            .retire_memory_entry(run_entry.id, run_entry.version, ids::USER, None)
            .await
            .expect(CASE),
    );
    assert_eq!(
        set_facts(
            store,
            run_entry.id,
            retired.version,
            MemoryPinChange::Clear,
            &[],
            None
        )
        .await,
        Err(StoreError::Constraint(memory_entry_closed(
            run_entry.id,
            MemoryState::Retired
        ))),
        "{CASE}: a closed entry is refused before its source is looked at"
    );

    let six = ["a", "b", "c", "d", "e", "f"];
    let bad_paths: [&[&str]; 6] = [
        &[],
        &six,
        &["."],
        &["a", "a"],
        &["/etc/passwd"],
        &["./src/lib.rs"],
    ];
    for paths in bad_paths {
        let refused = set_facts(
            store,
            entry.id,
            at,
            MemoryPinChange::Set(person_pin(elsewhere, paths)),
            &["R-NOPE-9"],
            None,
        )
        .await;
        assert!(
            refused_by_code(&refused, MEMORY_PIN_REFUSED),
            "{CASE}: the paths {paths:?} are refused before the repo and the keys, got {refused:?}"
        );
    }
    let mut blank = person_pin(repo, &["src/lib.rs"]);
    blank.commit = "  ".to_owned();
    let refused = set_facts(store, entry.id, at, MemoryPinChange::Set(blank), &[], None).await;
    assert!(
        refused_by_code(&refused, MEMORY_PIN_REFUSED),
        "{CASE}: a blank commit is refused, got {refused:?}"
    );
    for outside in [elsewhere, RepoId::new()] {
        let refused = set_facts(
            store,
            entry.id,
            at,
            MemoryPinChange::Set(person_pin(outside, &["src/lib.rs"])),
            &six,
            None,
        )
        .await;
        assert!(
            refused_by_code(&refused, MEMORY_PIN_OUTSIDE_THE_PROJECT),
            "{CASE}: repo {outside} is not the entry's project's, judged before the keys, got \
             {refused:?}"
        );
    }

    assert_eq!(
        set_facts(store, entry.id, at, good(), &six, None).await,
        Err(StoreError::Constraint(memory_stamps_too_many())),
        "{CASE}: six distinct keys are too many, judged before they are looked up"
    );
    let spaced = format!(" {} ", ent_1.key);
    assert_eq!(
        set_facts(
            store,
            entry.id,
            at,
            good(),
            &[
                &ent_1.key, &spaced, &ent_1.key, &ent_1.key, &ent_1.key, "R-NOPE-9"
            ],
            None,
        )
        .await,
        Err(StoreError::Constraint(memory_stamp_unknown("R-NOPE-9"))),
        "{CASE}: repeats count once, so two distinct keys are not too many; the unknown is named"
    );
    assert_eq!(
        set_facts(
            store,
            entry.id,
            at,
            good(),
            &[&ent_1.key, " R-NOPE-8 ", "R-NOPE-9"],
            None
        )
        .await,
        Err(StoreError::Constraint(memory_stamp_unknown("R-NOPE-8"))),
        "{CASE}: the first unknown key is named, trimmed"
    );
    assert_eq!(
        set_facts(store, entry.id, at, good(), &["", "  ", "R-NOPE-7"], None).await,
        Err(StoreError::Constraint(memory_stamp_unknown("R-NOPE-7"))),
        "{CASE}: a blank key is dropped, never named as unknown"
    );
    let blanks_and_five = ["", "a", " ", "b", "c", "\t", "d", "e", ""];
    assert_eq!(
        set_facts(store, entry.id, at, good(), &blanks_and_five, None).await,
        Err(StoreError::Constraint(memory_stamp_unknown("a"))),
        "{CASE}: blank keys do not count towards the five"
    );
    assert_eq!(
        set_facts(store, entry.id, at, good(), &[&agy_only.key], None).await,
        Err(StoreError::Constraint(memory_stamp_unknown(&agy_only.key))),
        "{CASE}: another project's key is unknown here"
    );
    assert_eq!(
        store
            .set_memory_facts(
                entry.id,
                at,
                MemoryFacts {
                    pin: good(),
                    requirement_keys: vec!["R-NOPE-9".to_owned()],
                },
                UserId::new(),
                Some(BoxId::new()),
            )
            .await,
        Err(StoreError::Constraint(memory_stamp_unknown("R-NOPE-9"))),
        "{CASE}: the keys are judged before the author and the box"
    );
    let ghost_author = store
        .set_memory_facts(
            entry.id,
            at,
            MemoryFacts {
                pin: good(),
                requirement_keys: Vec::new(),
            },
            UserId::new(),
            None,
        )
        .await;
    assert!(
        matches!(ghost_author, Err(StoreError::Constraint(_))),
        "{CASE}: an author that names no row is refused, got {ghost_author:?}"
    );
    let ghost_box = set_facts(store, entry.id, at, good(), &[], Some(BoxId::new())).await;
    assert!(
        matches!(ghost_box, Err(StoreError::Constraint(_))),
        "{CASE}: a box that names no row is refused, got {ghost_box:?}"
    );

    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None)
            .await
            .into_iter()
            .find(|row| row.id == entry.id),
        Some(moved),
        "{CASE}: no refusal moved the entry"
    );
    assert_eq!(
        memory_history(CASE, store, entry.id).await.len(),
        2,
        "{CASE}: no refusal wrote a revision"
    );
}
