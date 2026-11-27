//! MOD-166 M2 memory revalidation.

use super::*;

// -- MOD-166 M2: the run-end re-validation step (plan D1-D10) -----------------------------------

/// The commit a seeded entry is pinned at.
pub(super) const REVALIDATE_PINNED: &str = "89abcdef0123456789abcdef0123456789abcdef";

/// The default branch head the scripted pin view reads.
pub(super) const REVALIDATE_HEAD: &str = "1111111111111111111111111111111111111111";

/// The diff the scripted pin view shows for a pinned path.
pub(super) const REVALIDATE_DIFF: &str = "-const RETRIES: u32 = 3;\n+const RETRIES: u32 = 5;";

/// A quote of a seeded entry's own evidence: a block's span, so an amend may cite it.
pub(super) const REVALIDATE_QUOTE: &str = "error: linker `cc` not found";

/// MOD-166 M2: writes one run entry per seed through `write_run_memory`, as an earlier run's
/// capture step did, and ends that run. The entries are `active`, at version 1.
pub(super) async fn seed_entries<O: Orchestrate>(orch: &O, seeds: &[Seed<'_>]) -> Vec<MemoryEntry> {
    let store = orch.store();
    store
        .cite(
            ids::HTUI_ANA_2,
            ids::REQ_STO_1,
            htui_core::model::CitationKind::Addresses,
            None,
        )
        .await
        .expect("the item cites the requirement");
    let snapshot = store
        .run(ids::RUN_1)
        .await
        .expect("MemStore never fails a read")
        .and_then(|run| run.graph_snapshot)
        .expect("RUN_1 carries a snapshot");
    let run = store
        .create_run(htui_core::model::NewRun {
            id: RunId::new(),
            project_id: ids::PROJECT_HTUI,
            item_id: ids::HTUI_ANA_2,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: ids::USER,
            graph_snapshot: serde_json::from_value(snapshot).expect("RUN_1's snapshot decodes"),
            repo_scope: Vec::new(),
            queued_at: chrono::Utc::now(),
            batch_id: None,
            workspace_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("the seed run is created")
        .id;
    let owner = Uuid::now_v7();
    assert_eq!(
        store
            .claim_run(
                run,
                ids::BOX,
                owner,
                chrono::Utc::now(),
                TimeDelta::minutes(5)
            )
            .await
            .expect("the claim answers"),
        Claim::Admitted
    );
    let capture = store
        .create_step(htui_core::model::NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: htui_core::model::CAPTURE_POSITION,
            attempt: 1,
            fanout_index: 0,
            phase_name: htui_core::model::CAPTURE_KEY.to_owned(),
            agent_id: None,
            model: Some("light".to_owned()),
            role: StepRole::Stage,
            parent_step_id: None,
            node_key: Some(htui_core::model::CAPTURE_KEY.to_owned()),
        })
        .await
        .expect("the capture step is created")
        .id;
    let scrubber = htui_core::scrub::MinimalScrubber::new([]);
    let mut entries = Vec::new();
    for seed in seeds {
        let written = store
            .write_run_memory(
                StepFence::Lease(owner),
                capture,
                htui_core::model::NewRunMemory {
                    id: MemoryEntryId::new(),
                    kind: MemoryKind::Gotcha,
                    subject: MemorySubject::new(seed.subject, &scrubber).expect("a subject"),
                    body: MemoryBody::new("The linker is missing on a bare box.", &scrubber)
                        .expect("a body"),
                    evidence: htui_core::model::MemoryEvidence {
                        citations: vec![htui_core::model::MemoryCitation {
                            step_id: capture,
                            quote: REVALIDATE_QUOTE.to_owned(),
                        }],
                    },
                    commit: Some(REVALIDATE_PINNED.to_owned()),
                    pin: seed
                        .pin
                        .map(|(repo_id, paths)| htui_core::model::NewMemoryPin {
                            repo_id,
                            commit: REVALIDATE_PINNED.to_owned(),
                            paths: paths.iter().map(|path| (*path).to_owned()).collect(),
                        }),
                    requirements: seed.keys.iter().map(|key| (*key).to_owned()).collect(),
                    carry_stamps: Vec::new(),
                    supersedes: None,
                },
            )
            .await
            .expect("the capture write answers");
        let htui_core::model::RunMemoryWrite::Created(entry) = written else {
            panic!("a fresh subject is created: {written:?}");
        };
        entries.push(entry);
    }
    store
        .finish_run(run, RunStatus::Cancelled, None, chrono::Utc::now())
        .await
        .expect("the seed run ends");
    entries
}

/// `entry` doubted for `reason`, `minute` minutes after noon: the sweep's flag.
pub(super) async fn flag_suspect<O: Orchestrate>(
    orch: &O,
    entry: &MemoryEntry,
    reason: htui_core::model::SuspectReason,
    minute: u32,
) -> MemoryEntry {
    use chrono::TimeZone as _;
    let at = chrono::Utc
        .with_ymd_and_hms(2026, 11, 17, 12, minute, 0)
        .single()
        .expect("a valid instant");
    match orch
        .store()
        .flag_memory_suspect(entry.id, entry.version, reason, None, at)
        .await
        .expect("a live entry is flagged")
    {
        MemoryUpdate::Updated(head) => head,
        other @ MemoryUpdate::Diverged { .. } => panic!("the entry did not move: {other:?}"),
    }
}

/// `HTUI`'s entry `id`, as it is now.
pub(super) async fn entry_now<O: Orchestrate>(orch: &O, id: MemoryEntryId) -> MemoryEntry {
    htui_memory(orch)
        .await
        .into_iter()
        .find(|entry| entry.id == id)
        .expect("the entry exists")
}

/// The reasons of the entry's revisions, in version order.
pub(super) async fn revision_reasons<O: Orchestrate>(
    orch: &O,
    id: MemoryEntryId,
) -> Vec<(String, bool)> {
    orch.store()
        .memory_revisions(id)
        .await
        .expect("MemStore never fails a read")
        .expect("MemStore holds revisions")
        .into_iter()
        .map(|revision| (revision.reason, revision.author_id.is_some()))
        .collect()
}

/// Scripts the re-validation session's answer (phase `revalidate`, attempt 1).
pub(super) fn script_revalidate<O: Orchestrate>(orch: &O, answers: &serde_json::Value) {
    orch.script(
        htui_core::model::REVALIDATE_KEY,
        1,
        ScriptedStep::done_with_output(&serde_json::json!({ "answers": answers }).to_string()),
    );
}

/// The run's re-validation rows (role `stage`, `node_key` `revalidate`).
pub(super) fn revalidate_rows(steps: &[RunStep]) -> Vec<&RunStep> {
    steps
        .iter()
        .filter(|step| step.node_key.as_deref() == Some(htui_core::model::REVALIDATE_KEY))
        .collect()
}

/// The run's one re-validation row.
///
/// # Panics
/// When the run has none, or more than one.
pub(super) fn revalidate_row(steps: &[RunStep]) -> RunStep {
    let rows = revalidate_rows(steps);
    let [row] = rows.as_slice() else {
        panic!("one revalidate row: {steps:?}");
    };
    (*row).clone()
}

/// The item notes the re-validation step wrote (`memory re-validation…`).
pub(super) async fn revalidate_notes<O: Orchestrate>(orch: &O, item: ItemId) -> Vec<String> {
    notes_of(orch, item)
        .await
        .into_iter()
        .filter(|note| note.starts_with("memory re-validation"))
        .collect()
}

/// FEAT-3 ungated and clean (no capture is owed), with a light model set.
pub(super) async fn clean_feat_3_with_a_light_model<O: Orchestrate>(orch: &O) {
    feat_3_gated(orch, Gate::Never, |_| {}).await;
    set_light_model(orch);
}

/// The pin view the isolator answers, whatever it is asked.
pub(super) fn script_pin_view<O: Orchestrate>(orch: &O) {
    script_pin_view_of(orch, REVALIDATE_DIFF, false);
}

/// The pin view the isolator answers, whatever it is asked: `diff` at [`REVALIDATE_HEAD`], cut at
/// its source when `truncated`.
pub(super) fn script_pin_view_of<O: Orchestrate>(orch: &O, diff: &str, truncated: bool) {
    orch.isolator()
        .script_pin_view(Some(crate::isolate::PinView {
            head: REVALIDATE_HEAD.to_owned(),
            diff: diff.to_owned(),
            truncated,
        }));
}

/// MOD-166 M2 D4, D7: a pin-suspect entry the model re-confirms is active again with its pin moved
/// to the default branch head, its author none and its flags as they were; a run's entry it
/// retires is retired. Both are one revision by the model, on the `revalidate` row.
pub(super) async fn a_pin_suspect_entry_is_reconfirmed_and_a_run_entry_retired<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let repo = primary_repo(&orch).await;
    let seeded = seed_entries(
        &orch,
        &[
            Seed {
                subject: "Retry count",
                pin: Some((repo, &["src/retry.rs"])),
                keys: &[],
            },
            Seed {
                subject: "Old flag",
                pin: None,
                keys: &[],
            },
        ],
    )
    .await;
    let retry = flag_suspect(&orch, &seeded[0], htui_core::model::SuspectReason::Pin, 0).await;
    let flag = flag_suspect(&orch, &seeded[1], htui_core::model::SuspectReason::Usage, 1).await;
    clean_feat_3_with_a_light_model(&orch).await;
    script_pin_view(&orch);
    script_revalidate(
        &orch,
        &serde_json::json!([
            { "entry": "E1", "action": "reconfirm", "reason": "The constant still gates retries." },
            { "entry": "E2", "action": "retire", "reason": "The flag was removed." },
        ]),
    );
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);

    let steps = steps_of(&orch, run).await;
    assert!(
        capture_rows(&steps).is_empty(),
        "a clean run owes no capture"
    );
    let row = revalidate_row(&steps);
    assert_eq!(
        (
            row.role,
            row.position,
            row.attempt,
            row.phase_name.as_str(),
            row.status,
            row.agent_id,
            row.model.as_deref(),
        ),
        (
            StepRole::Stage,
            htui_core::model::REVALIDATE_POSITION,
            1,
            htui_core::model::REVALIDATE_KEY,
            StepStatus::Done,
            Some(ids::AGENT_AGY),
            Some(LIGHT_MODEL),
        )
    );
    let prompt = prompt_text(&orch, row.id).await;
    assert!(prompt.contains("Retry count"), "{prompt}");
    assert!(
        prompt.contains(REVALIDATE_DIFF),
        "the pin's diff:\n{prompt}"
    );
    assert_eq!(
        orch.isolator().pin_view_requests(),
        [(
            repo,
            "main".to_owned(),
            REVALIDATE_PINNED.to_owned(),
            vec!["src/retry.rs".to_owned()]
        )],
        "D8: the repo's default branch and the pinned commit and paths"
    );

    let retry_now = entry_now(&orch, retry.id).await;
    assert_eq!(
        (
            retry_now.state,
            retry_now.version,
            retry_now.freshness.suspect
        ),
        (
            htui_core::model::MemoryState::Active,
            retry.version + 1,
            None
        )
    );
    let pin = retry_now.freshness.pin.expect("the pin stays");
    assert_eq!(
        (pin.commit.as_str(), pin.paths),
        (REVALIDATE_HEAD, vec!["src/retry.rs".to_owned()]),
        "the pin moved to the head"
    );
    assert!(!retry_now.freshness.person_touched && !retry_now.freshness.trusted);
    assert_eq!(
        revision_reasons(&orch, retry.id).await.last(),
        Some(&("revalidated".to_owned(), false)),
        "no author: the model wrote it"
    );
    let flag_now = entry_now(&orch, flag.id).await;
    assert_eq!(flag_now.state, htui_core::model::MemoryState::Retired);
    assert_eq!(
        revision_reasons(&orch, flag.id).await.last(),
        Some(&("revalidation_retired".to_owned(), false))
    );
    assert_eq!(
        revalidate_notes(&orch, ids::HTUI_FEAT_3).await,
        [
            "memory re-validation: confirmed 1, amended 0, retired 1, left suspect 0, skipped 0, dropped 0"
        ]
    );
}

/// MOD-166 M2 D5: a requirement-suspect entry the model amends is superseded by a new run entry
/// that cites the `revalidate` row, keeps the old pin as it was (the model saw no diff, and a path
/// is gone at the head: R1b E1, E6), and keeps its requirement stamp though the run's item does
/// not cite it (A2).
pub(super) async fn a_requirement_suspect_entry_is_amended_and_the_old_one_superseded<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    let repo = primary_repo(&orch).await;
    let seeded = seed_entries(
        &orch,
        &[Seed {
            subject: "Offline data",
            pin: Some((repo, &["crates/htui-store/.sqlx", "src/gone.rs"])),
            keys: &["R-STO-1"],
        }],
    )
    .await;
    let old = flag_suspect(
        &orch,
        &seeded[0],
        htui_core::model::SuspectReason::Requirement,
        0,
    )
    .await;
    clean_feat_3_with_a_light_model(&orch).await;
    script_pin_view(&orch);
    orch.isolator().missing_paths(["src/gone.rs"]);
    script_revalidate(
        &orch,
        &serde_json::json!([{
            "entry": "E1",
            "action": "amend",
            "reason": "The requirement changed.",
            "body": "Install the linker before building on a bare box.",
            "evidence": [{ "block": "E1", "quote": REVALIDATE_QUOTE }],
        }]),
    );
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    let row = revalidate_row(&steps_of(&orch, run).await);
    assert_eq!(row.status, StepStatus::Done, "{row:?}");

    let old_now = entry_now(&orch, old.id).await;
    assert_eq!(old_now.state, htui_core::model::MemoryState::Superseded);
    let new = entry_now(
        &orch,
        old_now
            .superseded_by
            .expect("the old entry names its successor"),
    )
    .await;
    assert_eq!(
        (
            new.source,
            new.state,
            new.kind,
            new.subject.as_str(),
            new.body.as_str()
        ),
        (
            htui_core::model::MemorySource::Run,
            htui_core::model::MemoryState::Active,
            MemoryKind::Gotcha,
            "Offline data",
            "Install the linker before building on a bare box."
        )
    );
    let provenance = new.provenance.as_ref().expect("a run's entry");
    assert_eq!(
        (provenance.run_id, provenance.step_id, provenance.item_id),
        (Some(run), Some(row.id), Some(ids::HTUI_FEAT_3))
    );
    assert_eq!(
        new.evidence
            .as_ref()
            .expect("a run's entry has evidence")
            .citations
            .iter()
            .map(|citation| (citation.step_id, citation.quote.as_str()))
            .collect::<Vec<_>>(),
        [(row.id, REVALIDATE_QUOTE)],
        "it cites the revalidate row's block"
    );
    let version = orch
        .store()
        .requirement(ids::REQ_STO_1)
        .await
        .expect("MemStore never fails a read")
        .expect("the requirement exists")
        .version;
    assert_eq!(
        new.freshness.stamps,
        [htui_core::model::RequirementStamp {
            requirement_id: ids::REQ_STO_1,
            key: "R-STO-1".to_owned(),
            version,
        }],
        "the old stamp is carried, at the current version"
    );
    let pin = new.freshness.pin.expect("the old pin is kept");
    assert_eq!(
        (pin.repo_id, pin.commit.as_str(), pin.paths),
        (
            Some(repo),
            REVALIDATE_PINNED,
            vec![
                "crates/htui-store/.sqlx".to_owned(),
                "src/gone.rs".to_owned()
            ]
        ),
        "the old pin as it was: the pin may not move"
    );
    assert_eq!(
        revalidate_notes(&orch, ids::HTUI_FEAT_3).await,
        [
            "memory re-validation: confirmed 0, amended 1, retired 0, left suspect 0, skipped 0, dropped 0"
        ]
    );
}

/// MOD-166 M2 D3, D4: a person's suspect entry the model answers `retire` stays suspect, with the
/// model's reason as its note; the revision is `revalidation_declined`.
pub(super) async fn a_persons_suspect_entry_answered_retire_stays_suspect_with_the_note<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    let person = remember(
        &orch,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Release branch",
        "Releases are cut from `release`.",
    )
    .await;
    let person = flag_suspect(&orch, &person, htui_core::model::SuspectReason::Usage, 0).await;
    clean_feat_3_with_a_light_model(&orch).await;
    script_revalidate(
        &orch,
        &serde_json::json!([
            { "entry": "E1", "action": "retire", "reason": "The branch was renamed to `stable`." },
        ]),
    );
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    assert_eq!(
        revalidate_row(&steps_of(&orch, run).await).status,
        StepStatus::Done
    );

    let now = entry_now(&orch, person.id).await;
    assert_eq!(
        (
            now.state,
            now.version,
            now.freshness.suspect_note.as_deref()
        ),
        (
            htui_core::model::MemoryState::Suspect,
            person.version + 1,
            Some("The branch was renamed to `stable`.")
        )
    );
    assert_eq!(
        revision_reasons(&orch, person.id).await.last(),
        Some(&("revalidation_declined".to_owned(), false))
    );
    assert_eq!(
        revalidate_notes(&orch, ids::HTUI_FEAT_3).await,
        [
            "memory re-validation: confirmed 0, amended 0, retired 0, left suspect 1, skipped 0, dropped 0"
        ]
    );
}

/// MOD-166 M2 D4 (plan addition): a trusted run entry is a person's call. The model's `retire` and
/// its `amend` both leave it suspect with a note, and write no new entry.
pub(super) async fn a_trusted_run_entry_answered_retire_or_amend_stays_suspect<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let seeded = seed_entries(
        &orch,
        &[
            Seed {
                subject: "Linker one",
                pin: None,
                keys: &[],
            },
            Seed {
                subject: "Linker two",
                pin: None,
                keys: &[],
            },
        ],
    )
    .await;
    let mut trusted = Vec::new();
    for (minute, entry) in (0..).zip(&seeded) {
        let head = match orch
            .store()
            .set_memory_trusted(entry.id, entry.version, true, ids::USER, None)
            .await
            .expect("a live entry is trusted")
        {
            MemoryUpdate::Updated(head) => head,
            other @ MemoryUpdate::Diverged { .. } => panic!("the entry did not move: {other:?}"),
        };
        trusted
            .push(flag_suspect(&orch, &head, htui_core::model::SuspectReason::Pin, minute).await);
    }
    clean_feat_3_with_a_light_model(&orch).await;
    script_revalidate(
        &orch,
        &serde_json::json!([
            { "entry": "E1", "action": "retire", "reason": "Gone." },
            {
                "entry": "E2",
                "action": "amend",
                "reason": "Changed.",
                "body": "A new body the model may not write.",
                "evidence": [{ "block": "E2", "quote": REVALIDATE_QUOTE }],
            },
        ]),
    );
    let before = htui_memory(&orch).await.len();
    let (_, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);

    assert_eq!(
        htui_memory(&orch).await.len(),
        before,
        "nothing new is written"
    );
    for (entry, note) in trusted.iter().zip(["Gone.", "Changed."]) {
        let now = entry_now(&orch, entry.id).await;
        assert_eq!(
            (
                now.state,
                now.freshness.trusted,
                now.freshness.suspect_note.as_deref()
            ),
            (htui_core::model::MemoryState::Suspect, true, Some(note))
        );
    }
    assert_eq!(
        revalidate_notes(&orch, ids::HTUI_FEAT_3).await,
        [
            "memory re-validation: confirmed 0, amended 0, retired 0, left suspect 2, skipped 0, dropped 0"
        ]
    );
}

/// MOD-166 M2 D3: nothing suspect, no row and no note, though the switch is on and a light model
/// is set.
pub(super) async fn no_suspect_entry_writes_no_revalidate_row<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let repo = primary_repo(&orch).await;
    seed_entries(
        &orch,
        &[Seed {
            subject: "Healthy",
            pin: Some((repo, &["src/lib.rs"])),
            keys: &[],
        }],
    )
    .await;
    remember(
        &orch,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Also healthy",
        "A person's active entry.",
    )
    .await;
    clean_feat_3_with_a_light_model(&orch).await;
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    let steps = steps_of(&orch, run).await;
    assert!(revalidate_rows(&steps).is_empty(), "{steps:?}");
    assert!(revalidate_notes(&orch, ids::HTUI_FEAT_3).await.is_empty());
    assert!(orch.isolator().pin_view_requests().is_empty());
}

/// MOD-166 M2 D9: suspect entries but no light model: the row is created and passed `skipped`
/// with its reason, no session runs and no note is written.
pub(super) async fn revalidation_without_a_light_model_is_skipped_on_its_row<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let seeded = seed_entries(
        &orch,
        &[Seed {
            subject: "Linker",
            pin: None,
            keys: &[],
        }],
    )
    .await;
    let suspect = flag_suspect(&orch, &seeded[0], htui_core::model::SuspectReason::Usage, 0).await;
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    let row = revalidate_row(&steps_of(&orch, run).await);
    assert_eq!(
        (
            row.status,
            row.gate_outcome,
            row.gate_note.as_deref(),
            row.agent_id
        ),
        (
            StepStatus::Done,
            Some(GateOutcome::Skipped),
            Some("skipped: no light model configured"),
            None,
        )
    );
    assert!(
        orch.spec_for(&session(htui_core::model::REVALIDATE_KEY, 0))
            .is_none(),
        "no re-validation session"
    );
    assert_eq!(entry_now(&orch, suspect.id).await, suspect);
    assert!(revalidate_notes(&orch, ids::HTUI_FEAT_3).await.is_empty());
}

/// MOD-166 M2 D9: an answer that is not the expected JSON (the fake's unscripted
/// `scripted output`) fails the row with its reason and an item note; the run stays `done` and
/// the entry stays suspect.
pub(super) async fn a_malformed_revalidation_answer_fails_the_row_and_the_run_ends_done<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    let seeded = seed_entries(
        &orch,
        &[Seed {
            subject: "Linker",
            pin: None,
            keys: &[],
        }],
    )
    .await;
    let suspect = flag_suspect(&orch, &seeded[0], htui_core::model::SuspectReason::Usage, 0).await;
    clean_feat_3_with_a_light_model(&orch).await;
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    let row = run_of(&orch, run).await;
    assert_eq!((row.status, row.failure), (RunStatus::Done, None));
    let revalidate = revalidate_row(&steps_of(&orch, run).await);
    assert_eq!(revalidate.status, StepStatus::Failed);
    let reason = revalidate
        .gate_note
        .expect("a failed re-validation names its reason");
    assert!(reason.contains("not the expected JSON"), "{reason}");
    assert_eq!(
        revalidate_notes(&orch, ids::HTUI_FEAT_3).await,
        [format!("memory re-validation failed: {reason}")]
    );
    assert_eq!(entry_now(&orch, suspect.id).await, suspect);
}

/// MOD-166 M2 D2: a cancelled run never re-validates, whatever is suspect.
pub(super) async fn a_cancelled_run_never_revalidates<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let seeded = seed_entries(
        &orch,
        &[Seed {
            subject: "Linker",
            pin: None,
            keys: &[],
        }],
    )
    .await;
    flag_suspect(&orch, &seeded[0], htui_core::model::SuspectReason::Usage, 0).await;
    feat_3_gated(&orch, Gate::Never, |phase| {
        if phase.name == "plan" {
            phase.gate = Gate::Always;
        }
    })
    .await;
    set_light_model(&orch);
    script_revalidate(
        &orch,
        &serde_json::json!([{ "entry": "E1", "action": "reconfirm", "reason": "Fine." }]),
    );
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1))
    );
    orch.dispatch(Command::CancelRun { run })
        .await
        .expect("a parked run is cancellable");
    assert_eq!(run_of(&orch, run).await.status, RunStatus::Cancelled);
    let steps = steps_of(&orch, run).await;
    assert!(revalidate_rows(&steps).is_empty(), "{steps:?}");
}

/// MOD-166 M2 A1: a cancel that reaches the live re-validation session ends the walk `Cancelled`
/// with nothing written; the cancel path then cancels the row with the run.
pub(super) async fn a_cancel_during_revalidation_cancels_the_revalidate_row<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let seeded = seed_entries(
        &orch,
        &[Seed {
            subject: "Linker",
            pin: None,
            keys: &[],
        }],
    )
    .await;
    let suspect = flag_suspect(&orch, &seeded[0], htui_core::model::SuspectReason::Usage, 0).await;
    clean_feat_3_with_a_light_model(&orch).await;
    script_revalidate(
        &orch,
        &serde_json::json!([{ "entry": "E1", "action": "reconfirm", "reason": "Fine." }]),
    );
    let hold = orch.hold_sessions(&[(htui_core::model::REVALIDATE_KEY, 1)]);
    let run = orch
        .enqueue(ids::HTUI_FEAT_3)
        .await
        .expect("the graph resolves");
    let cancel = async {
        within(hold.live(1), "the re-validation session held").await;
        orch.cancel_walks(std::time::Duration::from_millis(10));
    };
    let (result, ()) = tokio::join!(orch.claim(run), cancel);
    assert!(
        matches!(&result, Err(EngineError::Cancelled { run: cancelled }) if *cancelled == run),
        "{result:?}"
    );
    assert_eq!(
        revalidate_row(&steps_of(&orch, run).await).status,
        StepStatus::Running,
        "the cancelled walk settles nothing"
    );
    orch.dispatch(Command::CancelRun { run })
        .await
        .expect("the run is cancellable");
    assert_eq!(run_of(&orch, run).await.status, RunStatus::Cancelled);
    assert_eq!(
        revalidate_row(&steps_of(&orch, run).await).status,
        StepStatus::Cancelled
    );
    assert_eq!(entry_now(&orch, suspect.id).await, suspect);
}

/// MOD-166 M2 D3: a crash during the re-validation session leaves its row `running`; the
/// adopter's walk interrupts it, never re-runs it, and finishes the run.
pub(super) async fn a_crash_during_revalidation_interrupts_it_and_finishes_the_run<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    let seeded = seed_entries(
        &orch,
        &[Seed {
            subject: "Linker",
            pin: None,
            keys: &[],
        }],
    )
    .await;
    let suspect = flag_suspect(&orch, &seeded[0], htui_core::model::SuspectReason::Usage, 0).await;
    clean_feat_3_with_a_light_model(&orch).await;
    script_revalidate(
        &orch,
        &serde_json::json!([{ "entry": "E1", "action": "reconfirm", "reason": "Fine." }]),
    );
    let stalled = orch.stall_after_done(htui_core::model::REVALIDATE_KEY, 1, None, false);
    let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;
    assert_eq!(
        revalidate_row(&steps_of(&orch, run).await).status,
        StepStatus::Running
    );

    let other = orch.restarted();
    assert_eq!(
        other.sweep().await.expect("the sweep adopts"),
        [Adopted {
            run,
            next: Next::Walk
        }]
    );
    let resumed = other.resume(run).await.expect("the adopter walks it");
    assert!(
        matches!(
            resumed,
            Resume::Walked(Rest {
                run: RunStatus::Done,
                ..
            })
        ),
        "{resumed:?}"
    );
    let row = revalidate_row(&steps_of(&other, run).await);
    assert_eq!(row.status, StepStatus::Failed, "interrupted, not re-run");
    assert!(
        row.gate_note
            .as_deref()
            .is_some_and(|note| note.starts_with("interrupted")),
        "{row:?}"
    );
    assert_eq!(entry_now(&other, suspect.id).await, suspect, "never re-run");
}

/// MOD-166 M2 D3: every write is compare-and-set on the version read at the row's start. A person
/// who moves the entry during the turn wins: the model's amend is skipped, nothing is written and
/// the run still ends.
pub(super) async fn an_amend_over_an_entry_a_person_moved_is_skipped<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let seeded = seed_entries(
        &orch,
        &[Seed {
            subject: "Linker",
            pin: None,
            keys: &[],
        }],
    )
    .await;
    let suspect = flag_suspect(&orch, &seeded[0], htui_core::model::SuspectReason::Usage, 0).await;
    clean_feat_3_with_a_light_model(&orch).await;
    script_revalidate(
        &orch,
        &serde_json::json!([{
            "entry": "E1",
            "action": "amend",
            "reason": "Changed.",
            "body": "A body the model wrote from a stale read.",
            "evidence": [{ "block": "E1", "quote": REVALIDATE_QUOTE }],
        }]),
    );
    let hold = orch.hold_sessions(&[(htui_core::model::REVALIDATE_KEY, 1)]);
    let before = htui_memory(&orch).await.len();
    let meddle = async {
        within(hold.live(1), "the re-validation session held").await;
        let moved = orch
            .store()
            .reconfirm_memory_entry(
                suspect.id,
                suspect.version,
                htui_core::model::MemoryReconfirm {
                    pin_commit: None,
                    author_id: ids::USER,
                    box_id: None,
                },
            )
            .await
            .expect("a person re-confirms");
        assert!(matches!(moved, MemoryUpdate::Updated(_)), "{moved:?}");
        hold.release();
    };
    let ((run, rest), ()) = within(
        async { tokio::join!(start(&orch, ids::HTUI_FEAT_3), meddle) },
        "the end",
    )
    .await;
    assert_eq!(rest.run, RunStatus::Done);
    assert_eq!(
        revalidate_row(&steps_of(&orch, run).await).status,
        StepStatus::Done
    );
    assert_eq!(
        htui_memory(&orch).await.len(),
        before,
        "nothing was written"
    );
    let now = entry_now(&orch, suspect.id).await;
    assert_eq!(
        (now.state, now.version, now.freshness.person_touched),
        (
            htui_core::model::MemoryState::Active,
            suspect.version + 1,
            true
        ),
        "the person's re-confirm stands"
    );
    assert_eq!(
        revalidate_notes(&orch, ids::HTUI_FEAT_3).await,
        [
            "memory re-validation: confirmed 0, amended 0, retired 0, left suspect 0, skipped 1, dropped 0"
        ]
    );
}

/// MOD-166 M2 D3: an entry the model declined (its `suspect_note` is set) is not offered at the
/// next run end, so a person's suspect entry does not burn tokens every run.
pub(super) async fn a_declined_entry_is_not_offered_at_the_next_run_end<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let person = remember(
        &orch,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Release branch",
        "Releases are cut from `release`.",
    )
    .await;
    let person = flag_suspect(&orch, &person, htui_core::model::SuspectReason::Usage, 0).await;
    clean_feat_3_with_a_light_model(&orch).await;
    script_revalidate(
        &orch,
        &serde_json::json!([{ "entry": "E1", "action": "retire", "reason": "Renamed." }]),
    );
    let (first, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    revalidate_row(&steps_of(&orch, first).await);
    let declined = entry_now(&orch, person.id).await;
    assert_eq!(declined.freshness.suspect_note.as_deref(), Some("Renamed."));

    let (second, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    let steps = steps_of(&orch, second).await;
    assert!(revalidate_rows(&steps).is_empty(), "{steps:?}");
    assert_eq!(entry_now(&orch, person.id).await, declined);
    assert_eq!(revalidate_notes(&orch, ids::HTUI_FEAT_3).await.len(), 1);
}

/// The pin entry `id` has now: its commit and paths.
pub(super) async fn pin_now<O: Orchestrate>(orch: &O, id: MemoryEntryId) -> (String, Vec<String>) {
    let pin = entry_now(orch, id)
        .await
        .freshness
        .pin
        .expect("the entry is pinned");
    (pin.commit, pin.paths)
}

/// A seeded pin as it was written: [`REVALIDATE_PINNED`] and `paths`.
pub(super) fn seeded_pin(paths: &[&str]) -> (String, Vec<String>) {
    (
        REVALIDATE_PINNED.to_owned(),
        paths.iter().map(|path| (*path).to_owned()).collect(),
    )
}

/// MOD-166 M2 R1b (E1, D8): a re-confirm moves a pin only to a head whose whole diff the model
/// saw. A usage-suspect pinned entry is shown no diff, and a pin-suspect one's diff was cut at its
/// source: both are re-confirmed and keep their pin's commit.
pub(super) async fn a_reconfirm_keeps_the_pin_unless_the_model_saw_its_whole_diff<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    let repo = primary_repo(&orch).await;
    let seeded = seed_entries(
        &orch,
        &[
            Seed {
                subject: "Retry count",
                pin: Some((repo, &["src/retry.rs"])),
                keys: &[],
            },
            Seed {
                subject: "Retry flake",
                pin: Some((repo, &["src/retry.rs"])),
                keys: &[],
            },
        ],
    )
    .await;
    let usage = flag_suspect(&orch, &seeded[0], htui_core::model::SuspectReason::Usage, 0).await;
    let cut = flag_suspect(&orch, &seeded[1], htui_core::model::SuspectReason::Pin, 1).await;
    clean_feat_3_with_a_light_model(&orch).await;
    script_pin_view_of(&orch, REVALIDATE_DIFF, true);
    script_revalidate(
        &orch,
        &serde_json::json!([
            { "entry": "E1", "action": "reconfirm", "reason": "The flake is still there." },
            { "entry": "E2", "action": "reconfirm", "reason": "The constant still gates retries." },
        ]),
    );
    let (_, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);

    for entry in [&usage, &cut] {
        assert_eq!(
            entry_now(&orch, entry.id).await.state,
            htui_core::model::MemoryState::Active,
            "re-confirmed"
        );
        assert_eq!(
            pin_now(&orch, entry.id).await,
            seeded_pin(&["src/retry.rs"]),
            "{:?} keeps its pin: no whole diff was shown",
            entry.freshness.suspect
        );
    }
    assert_eq!(
        revalidate_notes(&orch, ids::HTUI_FEAT_3).await,
        [
            "memory re-validation: confirmed 2, amended 0, retired 0, left suspect 0, skipped 0, dropped 0"
        ]
    );
}

/// MOD-166 M2 R1b (E1): a pin-suspect entry whose diff the pack cut to meet its token cap is
/// re-confirmed and keeps its pin: the model never saw the diff's tail.
pub(super) async fn a_pin_diff_the_pack_cut_keeps_the_pin<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let repo = primary_repo(&orch).await;
    let seeded = seed_entries(
        &orch,
        &[Seed {
            subject: "Retry count",
            pin: Some((repo, &["src/retry.rs"])),
            keys: &[],
        }],
    )
    .await;
    let suspect = flag_suspect(&orch, &seeded[0], htui_core::model::SuspectReason::Pin, 0).await;
    clean_feat_3_with_a_light_model(&orch).await;
    let long = format!(
        "{REVALIDATE_DIFF}\n{}",
        "+let filler_line = 1;\n".repeat(2_000)
    );
    script_pin_view_of(&orch, &long, false);
    script_revalidate(
        &orch,
        &serde_json::json!([
            { "entry": "E1", "action": "reconfirm", "reason": "The constant still gates retries." },
        ]),
    );
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    let prompt = prompt_text(&orch, revalidate_row(&steps_of(&orch, run).await).id).await;
    assert!(
        prompt.contains("characters of the diff cut"),
        "the pack cut the diff:\n{prompt}"
    );

    let now = entry_now(&orch, suspect.id).await;
    assert_eq!(now.state, htui_core::model::MemoryState::Active);
    assert_eq!(
        pin_now(&orch, suspect.id).await,
        seeded_pin(&["src/retry.rs"]),
        "the pin stays where it was"
    );
}

/// MOD-166 M2 R1b (E1, E6): a pin-suspect entry whose whole diff was shown keeps its pin when a
/// pinned path is gone at the head; one whose every path is still there moves, and its amend is
/// pinned at the head with all of them.
pub(super) async fn a_pinned_path_gone_at_the_head_keeps_the_pin_and_a_whole_diff_moves_it<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    let repo = primary_repo(&orch).await;
    let seeded = seed_entries(
        &orch,
        &[
            Seed {
                subject: "Retry count",
                pin: Some((repo, &["src/retry.rs", "src/gone.rs"])),
                keys: &[],
            },
            Seed {
                subject: "Retry flake",
                pin: Some((repo, &["src/retry.rs"])),
                keys: &[],
            },
        ],
    )
    .await;
    let gone = flag_suspect(&orch, &seeded[0], htui_core::model::SuspectReason::Pin, 0).await;
    let whole = flag_suspect(&orch, &seeded[1], htui_core::model::SuspectReason::Pin, 1).await;
    clean_feat_3_with_a_light_model(&orch).await;
    script_pin_view(&orch);
    orch.isolator().missing_paths(["src/gone.rs"]);
    script_revalidate(
        &orch,
        &serde_json::json!([
            { "entry": "E1", "action": "reconfirm", "reason": "The constant still gates retries." },
            {
                "entry": "E2",
                "action": "amend",
                "reason": "The count changed.",
                "body": "Retries are capped at five.",
                "evidence": [{ "block": "E2", "quote": REVALIDATE_QUOTE }],
            },
        ]),
    );
    let (_, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);

    assert!(
        orch.isolator().paths_at_requests().contains(&(
            repo,
            REVALIDATE_HEAD.to_owned(),
            vec!["src/retry.rs".to_owned(), "src/gone.rs".to_owned()]
        )),
        "the pinned paths are looked up at the head: {:?}",
        orch.isolator().paths_at_requests()
    );
    assert_eq!(
        entry_now(&orch, gone.id).await.state,
        htui_core::model::MemoryState::Active
    );
    assert_eq!(
        pin_now(&orch, gone.id).await,
        seeded_pin(&["src/retry.rs", "src/gone.rs"]),
        "a path gone at the head keeps the pin"
    );
    let old = entry_now(&orch, whole.id).await;
    assert_eq!(old.state, htui_core::model::MemoryState::Superseded);
    let new = old
        .superseded_by
        .expect("the old entry names its successor");
    assert_eq!(
        pin_now(&orch, new).await,
        (REVALIDATE_HEAD.to_owned(), vec!["src/retry.rs".to_owned()]),
        "a whole diff and every path at the head: the amend is pinned at the head"
    );
    assert_eq!(
        revalidate_notes(&orch, ids::HTUI_FEAT_3).await,
        [
            "memory re-validation: confirmed 1, amended 1, retired 0, left suspect 0, skipped 0, dropped 0"
        ]
    );
}

/// MOD-166 M2 R1b (E2): an amend is compare-and-set on the version read at the row's start. A
/// person who retires the entry during the turn wins: the amend writes nothing, so the entry is
/// not re-created, and the answer counts as skipped.
pub(super) async fn an_amend_over_an_entry_a_person_retired_is_not_recreated<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let seeded = seed_entries(
        &orch,
        &[Seed {
            subject: "Linker",
            pin: None,
            keys: &[],
        }],
    )
    .await;
    let suspect = flag_suspect(&orch, &seeded[0], htui_core::model::SuspectReason::Usage, 0).await;
    clean_feat_3_with_a_light_model(&orch).await;
    script_revalidate(
        &orch,
        &serde_json::json!([{
            "entry": "E1",
            "action": "amend",
            "reason": "Changed.",
            "body": "A body the model wrote from a stale read.",
            "evidence": [{ "block": "E1", "quote": REVALIDATE_QUOTE }],
        }]),
    );
    let hold = orch.hold_sessions(&[(htui_core::model::REVALIDATE_KEY, 1)]);
    let before = htui_memory(&orch).await.len();
    let meddle = async {
        within(hold.live(1), "the re-validation session held").await;
        let retired = orch
            .store()
            .retire_memory_entry(suspect.id, suspect.version, ids::USER, None)
            .await
            .expect("a person retires");
        assert!(matches!(retired, MemoryUpdate::Updated(_)), "{retired:?}");
        hold.release();
    };
    let ((run, rest), ()) = within(
        async { tokio::join!(start(&orch, ids::HTUI_FEAT_3), meddle) },
        "the end",
    )
    .await;
    assert_eq!(rest.run, RunStatus::Done);
    assert_eq!(
        revalidate_row(&steps_of(&orch, run).await).status,
        StepStatus::Done
    );
    assert_eq!(
        htui_memory(&orch).await.len(),
        before,
        "nothing was written: the subject is not re-created"
    );
    let now = entry_now(&orch, suspect.id).await;
    assert_eq!(
        (now.state, now.version, now.superseded_by),
        (
            htui_core::model::MemoryState::Retired,
            suspect.version + 1,
            None
        ),
        "the person's retire stands"
    );
    assert_eq!(
        revalidate_notes(&orch, ids::HTUI_FEAT_3).await,
        [
            "memory re-validation: confirmed 0, amended 0, retired 0, left suspect 0, skipped 1, dropped 0"
        ]
    );
}

/// Another run of `HTUI`'s, claimed, with a `revalidate` row: a writer that is not the run under
/// test. Its lease owner and the row.
pub(super) async fn another_runs_revalidate_row<O: Orchestrate>(orch: &O) -> (Uuid, StepId) {
    let store = orch.store();
    let snapshot = store
        .run(ids::RUN_1)
        .await
        .expect("MemStore never fails a read")
        .and_then(|run| run.graph_snapshot)
        .expect("RUN_1 carries a snapshot");
    let run = store
        .create_run(htui_core::model::NewRun {
            id: RunId::new(),
            project_id: ids::PROJECT_HTUI,
            item_id: ids::HTUI_ANA_2,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: ids::USER,
            graph_snapshot: serde_json::from_value(snapshot).expect("RUN_1's snapshot decodes"),
            repo_scope: Vec::new(),
            queued_at: chrono::Utc::now(),
            batch_id: None,
            workspace_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("the other run is created")
        .id;
    let owner = Uuid::now_v7();
    assert_eq!(
        store
            .claim_run(
                run,
                ids::BOX,
                owner,
                chrono::Utc::now(),
                TimeDelta::minutes(5)
            )
            .await
            .expect("the claim answers"),
        Claim::Admitted
    );
    let row = store
        .create_step(htui_core::model::NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: htui_core::model::REVALIDATE_POSITION,
            attempt: 1,
            fanout_index: 0,
            phase_name: htui_core::model::REVALIDATE_KEY.to_owned(),
            agent_id: None,
            model: Some("light".to_owned()),
            role: StepRole::Stage,
            parent_step_id: None,
            node_key: Some(htui_core::model::REVALIDATE_KEY.to_owned()),
        })
        .await
        .expect("the other run's revalidate step is created")
        .id;
    (owner, row)
}

/// MOD-166 M2 R1b (E2): another run's re-validation that re-confirms the entry during the turn
/// wins: this run's amend does not supersede it, writes nothing and counts as skipped.
pub(super) async fn an_amend_over_an_entry_another_run_reconfirmed_does_not_supersede_it<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    let seeded = seed_entries(
        &orch,
        &[Seed {
            subject: "Linker",
            pin: None,
            keys: &[],
        }],
    )
    .await;
    let suspect = flag_suspect(&orch, &seeded[0], htui_core::model::SuspectReason::Usage, 0).await;
    clean_feat_3_with_a_light_model(&orch).await;
    script_revalidate(
        &orch,
        &serde_json::json!([{
            "entry": "E1",
            "action": "amend",
            "reason": "Changed.",
            "body": "A body the model wrote from a stale read.",
            "evidence": [{ "block": "E1", "quote": REVALIDATE_QUOTE }],
        }]),
    );
    let (owner, other) = another_runs_revalidate_row(&orch).await;
    let hold = orch.hold_sessions(&[(htui_core::model::REVALIDATE_KEY, 1)]);
    let before = htui_memory(&orch).await.len();
    let meddle = async {
        within(hold.live(1), "the re-validation session held").await;
        let moved = orch
            .store()
            .revalidate_memory_entry(
                StepFence::Lease(owner),
                other,
                suspect.id,
                suspect.version,
                htui_core::model::MemoryRevalidation::Reconfirm { pin_commit: None },
            )
            .await
            .expect("the other run re-confirms");
        assert!(matches!(moved, MemoryUpdate::Updated(_)), "{moved:?}");
        hold.release();
    };
    let ((run, rest), ()) = within(
        async { tokio::join!(start(&orch, ids::HTUI_FEAT_3), meddle) },
        "the end",
    )
    .await;
    assert_eq!(rest.run, RunStatus::Done);
    assert_eq!(
        revalidate_row(&steps_of(&orch, run).await).status,
        StepStatus::Done
    );
    assert_eq!(
        htui_memory(&orch).await.len(),
        before,
        "nothing was written"
    );
    let now = entry_now(&orch, suspect.id).await;
    assert_eq!(
        (
            now.state,
            now.version,
            now.superseded_by,
            now.freshness.person_touched
        ),
        (
            htui_core::model::MemoryState::Active,
            suspect.version + 1,
            None,
            false
        ),
        "the other run's re-confirm stands, not superseded"
    );
    assert_eq!(
        revalidate_notes(&orch, ids::HTUI_FEAT_3).await,
        [
            "memory re-validation: confirmed 0, amended 0, retired 0, left suspect 0, skipped 1, dropped 0"
        ]
    );
}

/// MOD-166 M2 R1b (E3, plan A10): after a turn that settled, an offered entry the model left
/// unanswered (here beside an answer the parse dropped) is declined with a note, so it is not
/// offered at the next run end and newer suspects get their turn.
pub(super) async fn an_entry_the_turn_left_unanswered_is_declined_and_not_offered_again<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    let seeded = seed_entries(
        &orch,
        &[
            Seed {
                subject: "Linker one",
                pin: None,
                keys: &[],
            },
            Seed {
                subject: "Linker two",
                pin: None,
                keys: &[],
            },
        ],
    )
    .await;
    let answered = flag_suspect(&orch, &seeded[0], htui_core::model::SuspectReason::Usage, 0).await;
    let unanswered =
        flag_suspect(&orch, &seeded[1], htui_core::model::SuspectReason::Usage, 1).await;
    clean_feat_3_with_a_light_model(&orch).await;
    script_revalidate(
        &orch,
        &serde_json::json!([
            { "entry": "E1", "action": "reconfirm", "reason": "Still true." },
            { "entry": "E9", "action": "retire", "reason": "No such block." },
        ]),
    );
    let (first, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    assert_eq!(
        revalidate_row(&steps_of(&orch, first).await).status,
        StepStatus::Done
    );
    assert_eq!(
        entry_now(&orch, answered.id).await.state,
        htui_core::model::MemoryState::Active
    );
    let declined = entry_now(&orch, unanswered.id).await;
    assert_eq!(
        (
            declined.state,
            declined.version,
            declined.freshness.suspect_note.as_deref()
        ),
        (
            htui_core::model::MemoryState::Suspect,
            unanswered.version + 1,
            Some("not judged by the re-validation turn")
        )
    );
    assert_eq!(
        revision_reasons(&orch, unanswered.id).await.last(),
        Some(&("revalidation_declined".to_owned(), false))
    );
    assert_eq!(
        revalidate_notes(&orch, ids::HTUI_FEAT_3).await,
        [
            "memory re-validation: confirmed 1, amended 0, retired 0, left suspect 1, skipped 0, dropped 1"
        ]
    );

    let (second, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    let steps = steps_of(&orch, second).await;
    assert!(revalidate_rows(&steps).is_empty(), "{steps:?}");
    assert_eq!(entry_now(&orch, unanswered.id).await, declined);
}

/// MOD-166 M2 R1b (E3, plan A10): an entry whose block alone does not fit the evidence cap is not
/// offered: it is declined with a note, and the others are judged. Without it the oldest suspect
/// emptied the pack and failed the row at every run end.
pub(super) async fn an_entry_too_large_to_revalidate_is_declined_and_the_others_judged<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    let seeded = seed_entries(
        &orch,
        &[
            Seed {
                subject: "Store rows",
                pin: None,
                keys: &["R-STO-1"],
            },
            Seed {
                subject: "Old flag",
                pin: None,
                keys: &[],
            },
        ],
    )
    .await;
    let requirement = orch
        .store()
        .requirement(ids::REQ_STO_1)
        .await
        .expect("MemStore never fails a read")
        .expect("the requirement exists");
    orch.store()
        .amend_requirement(
            ids::REQ_STO_1,
            requirement.version,
            htui_core::model::RequirementPatch {
                body: Some("The store keeps every row it was given. ".repeat(2_500)),
                rationale: None,
                priority: None,
                author_id: ids::USER,
                box_id: Some(ids::BOX),
                reason: "amended".to_owned(),
            },
            ids::HTUI_ANA_2,
        )
        .await
        .expect("the requirement is amended");
    let large = flag_suspect(
        &orch,
        &entry_now(&orch, seeded[0].id).await,
        htui_core::model::SuspectReason::Requirement,
        0,
    )
    .await;
    let small = flag_suspect(&orch, &seeded[1], htui_core::model::SuspectReason::Usage, 1).await;
    clean_feat_3_with_a_light_model(&orch).await;
    script_revalidate(
        &orch,
        &serde_json::json!([
            { "entry": "E1", "action": "retire", "reason": "The flag was removed." },
        ]),
    );
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    let row = revalidate_row(&steps_of(&orch, run).await);
    assert_eq!(row.status, StepStatus::Done, "{row:?}");
    let prompt = prompt_text(&orch, row.id).await;
    assert!(prompt.contains("Old flag"), "{prompt}");
    assert!(
        !prompt.contains("Store rows"),
        "the large entry is not offered"
    );

    let declined = entry_now(&orch, large.id).await;
    assert_eq!(
        (
            declined.state,
            declined.version,
            declined.freshness.suspect_note.as_deref()
        ),
        (
            htui_core::model::MemoryState::Suspect,
            large.version + 1,
            Some("too large to re-validate")
        )
    );
    assert_eq!(
        entry_now(&orch, small.id).await.state,
        htui_core::model::MemoryState::Retired
    );
    assert_eq!(
        revalidate_notes(&orch, ids::HTUI_FEAT_3).await,
        [
            "memory re-validation: confirmed 0, amended 0, retired 1, left suspect 1, skipped 0, dropped 0"
        ]
    );
}
