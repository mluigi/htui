//! MOD-163 M2 memory; MOD-164 run-end capture.

use super::*;

// -- MOD-163 M2: project memory reaches the walk (plan D11, D12, D18) ----------------------------

/// MOD-163: writes one active memory entry of `kind` into `project` through `WriteStore`, as the
/// M3 pane would (a person's, no box).
///
/// # Panics
/// When the text is refused or the store refuses the write.
pub(super) async fn remember<O: Orchestrate>(
    orch: &O,
    project: ProjectId,
    kind: MemoryKind,
    subject: &str,
    body: &str,
) -> MemoryEntry {
    orch.store()
        .create_memory_entry(project, new_memory(kind, subject, body))
        .await
        .expect("the store takes a plain entry")
}

/// A person's new memory entry with a fresh id, its text checked by an empty scrubber.
///
/// # Panics
/// When the text is refused, which a case's plain text never is.
pub(super) fn new_memory(kind: MemoryKind, subject: &str, body: &str) -> NewMemoryEntry {
    let scrubber = htui_core::scrub::MinimalScrubber::new([]);
    NewMemoryEntry {
        id: MemoryEntryId::new(),
        kind,
        subject: MemorySubject::new(subject, &scrubber).expect("a plain subject"),
        body: MemoryBody::new(body, &scrubber).expect("a plain body"),
        created_by: ids::USER,
        box_id: None,
    }
}

/// The `memory` section of a prompt's text, from its opening tag to its `</section>`, or `None`
/// when the prompt carries none.
pub(super) fn memory_section(text: &str) -> Option<&str> {
    const OPEN: &str = "<section name=\"memory\">";
    const CLOSE: &str = "</section>";
    let start = text.find(OPEN)?;
    let end = start + text[start..].find(CLOSE)? + CLOSE.len();
    Some(&text[start..end])
}

/// The `memory` section of `step`'s recorded prompt.
///
/// # Panics
/// When the prompt carries none, which is what the caller asserts it does.
pub(super) async fn memory_of_step<O: Orchestrate>(orch: &O, step: StepId) -> String {
    let text = prompt_text(orch, step).await;
    memory_section(&text)
        .unwrap_or_else(|| panic!("the step's prompt carries a memory section:\n{text}"))
        .to_owned()
}

/// MOD-163 D11, D12, D14: an active entry of `FEAT-3`'s project reaches every phase step's prompt
/// as `sections[1]` (no persona), the same frozen bytes in each; another project's entry reaches
/// none of them.
pub(super) async fn a_memory_entry_reaches_every_phase_prompt_of_its_project<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let ours = remember(
        &orch,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "Build cache",
        "Clear target/ when the sqlx offline data goes stale.",
    )
    .await;
    let theirs = remember(
        &orch,
        ids::PROJECT_AGY,
        MemoryKind::Fact,
        "Elsewhere",
        "Another project's note stays in that project.",
    )
    .await;

    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let rest = approve(&orch, run, 4).await;
    assert_eq!(rest.run, RunStatus::Done, "the four phases walked");
    let steps = steps_of(&orch, run).await;
    assert_eq!(steps.len(), 4, "one step per phase");
    let first = memory_of_step(&orch, steps[0].id).await;
    for step in &steps {
        let sections = prompt_sections(&orch, step.id).await;
        assert_eq!(
            sections.get(..2),
            Some(["template".to_owned(), "memory".to_owned()].as_slice()),
            "`{}`: {sections:?}",
            step.phase_name
        );
        let text = prompt_text(&orch, step.id).await;
        assert!(text.contains(&ours.body), "`{}`:\n{text}", step.phase_name);
        assert!(
            !text.contains(&theirs.body),
            "`{}`:\n{text}",
            step.phase_name
        );
        assert_eq!(
            memory_of_step(&orch, step.id).await,
            first,
            "`{}` renders the run's one frozen memory",
            step.phase_name
        );
    }
}

/// MOD-163 D11 (blueprint P-8): a retired entry and a superseded one never reach the prompt; the
/// successor does, and the snapshot's `total` counts only it.
pub(super) async fn closed_memory_entries_never_reach_a_prompt<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let retired = remember(
        &orch,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Retired fact",
        "This note was retired before the run.",
    )
    .await;
    let retire = orch
        .store()
        .retire_memory_entry(retired.id, retired.version, ids::USER, None)
        .await
        .expect("the entry is live");
    assert!(matches!(retire, MemoryUpdate::Updated(_)), "{retire:?}");
    let old = remember(
        &orch,
        ids::PROJECT_HTUI,
        MemoryKind::Decision,
        "Error crates",
        "The superseded wording of the decision.",
    )
    .await;
    let successor = new_memory(
        MemoryKind::Decision,
        "Error crates",
        "Library crates use thiserror; binaries use anyhow.",
    );
    let replaced = orch
        .store()
        .supersede_memory_entry(old.id, old.version, successor.clone())
        .await
        .expect("the old entry is live");
    assert!(
        matches!(replaced, MemorySupersede::Superseded { .. }),
        "{replaced:?}"
    );

    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let prd = at(&steps_of(&orch, run).await, 0, 1).clone();
    let text = prompt_text(&orch, prd.id).await;
    assert!(text.contains(successor.body.as_str()), "{text}");
    assert!(!text.contains(&retired.body), "{text}");
    assert!(!text.contains(&old.body), "{text}");
    let memory = snapshot_of(&orch, run)
        .await
        .memory
        .expect("the successor is active");
    assert_eq!(memory.total, 1, "only the successor is active");
    assert_eq!(
        memory
            .entries
            .iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        [successor.id]
    );
}

/// MOD-163 D11 (`R-PRM-1`), the persona case's twin: an entry amended and then retired after
/// `StartRun` does not reach the run. The next step, a retry and a resume render the run-start
/// bytes, and the snapshot keeps version 1.
pub(super) async fn a_memory_edit_after_start_run_does_not_reach_the_run<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let entry = remember(
        &orch,
        ids::PROJECT_HTUI,
        MemoryKind::Lesson,
        "Small commits",
        "Commit at every blueprint boundary.",
    )
    .await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.position, Some(0), "the run parks at `prd`");
    let frozen = memory_of_step(&orch, at(&steps_of(&orch, run).await, 0, 1).id).await;
    assert!(frozen.contains(&entry.body), "{frozen}");

    let scrubber = htui_core::scrub::MinimalScrubber::new([]);
    let amended = orch
        .store()
        .amend_memory_entry(
            entry.id,
            entry.version,
            MemoryPatch {
                body: Some(MemoryBody::new("An amended body.", &scrubber).expect("plain")),
                author_id: ids::USER,
                ..MemoryPatch::default()
            },
        )
        .await
        .expect("the entry is live");
    let MemoryUpdate::Updated(amended) = amended else {
        panic!("the token is current: {amended:?}");
    };

    let (parked, _) = answer(&orch, run, GateAnswer::Approved).await;
    assert_eq!(parked.position, 0);
    let plan = at(&steps_of(&orch, run).await, 1, 1).clone();
    assert_eq!(
        memory_of_step(&orch, plan.id).await,
        frozen,
        "the next step reads the memory frozen at `StartRun`"
    );

    let retired = orch
        .store()
        .retire_memory_entry(amended.id, amended.version, ids::USER, None)
        .await
        .expect("the entry is live");
    assert!(matches!(retired, MemoryUpdate::Updated(_)), "{retired:?}");
    let outcome = orch
        .dispatch(Command::RetryStep { run, step: plan.id })
        .await
        .expect("a parked step is retryable within its budget");
    assert!(
        matches!(outcome, CommandOutcome::Retried { .. }),
        "{outcome:?}"
    );
    let retry = at(&steps_of(&orch, run).await, 1, 2).clone();
    assert_eq!(
        memory_of_step(&orch, retry.id).await,
        frozen,
        "a retry reads the memory frozen at `StartRun`"
    );

    // Review R2-2: a resume walks from the stored snapshot, not from the live (now retired)
    // entry, so the step it starts renders the run-start bytes too.
    approve_without_walking(&orch, run, ids::HTUI_FEAT_3).await;
    let resumed = orch.resume(run).await.expect("the run is readable");
    let Resume::Walked(rest) = resumed else {
        panic!("memory is outside the topology, so the snapshot still hashes: {resumed:?}");
    };
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(2)),
        "the resume walked to the third phase's gate"
    );
    let third = at(&steps_of(&orch, run).await, 2, 1).clone();
    assert_eq!(
        memory_of_step(&orch, third.id).await,
        frozen,
        "a resumed run reads the memory frozen at `StartRun`"
    );
    let snapshot = snapshot_of(&orch, run).await;
    let memory = snapshot.memory.expect("the run froze the entry");
    assert_eq!(
        memory
            .entries
            .iter()
            .map(|entry| (entry.id, entry.version, entry.body.as_str()))
            .collect::<Vec<_>>(),
        [(entry.id, 1, entry.body.as_str())],
        "the snapshot keeps the run-start version and text"
    );
}

/// MOD-163 D18: the three candidates of a judged fan-out carry byte-identical memory sections;
/// the judge's own sections carry none (its task replays a candidate's prompt).
pub(super) async fn fan_out_siblings_carry_byte_identical_memory_sections<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    fan_research(&orch, Gate::Never, false).await;
    set_judge(&orch, ids::HTUI_ANA_2).await;
    research_candidates(&orch, 1);
    judge_both(&orch, "research", 1, 1, "the most thorough");
    let project = item_of(&orch, ids::HTUI_ANA_2).await.project_id;
    remember(
        &orch,
        project,
        MemoryKind::Fact,
        "Research sources",
        "Cite the ANA document a finding comes from.",
    )
    .await;

    let (run, rest) = start(&orch, ids::HTUI_ANA_2).await;
    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::Done, None, None)
    );
    let steps = steps_of(&orch, run).await;
    let first = memory_of_step(&orch, candidate(&steps, 0, 1, 0).id).await;
    for index in 1..3 {
        assert_eq!(
            memory_of_step(&orch, candidate(&steps, 0, 1, index).id).await,
            first,
            "candidate {index}"
        );
    }
    let judge = judge_of(&steps, 0, 1).expect("the judge is a step");
    let sections = prompt_sections(&orch, judge.id).await;
    assert!(
        !sections.iter().any(|section| section == "memory"),
        "the judge carries no memory (D18): {sections:?}"
    );
}

/// MOD-163 D11: a snapshot written before MOD-163 has no `memory` key. Such a run resumes (no
/// `SnapshotTampered`: memory is outside the topology) and its next step renders no memory, even
/// though the project now has an active entry.
pub(super) async fn a_snapshot_without_memory_resumes_with_no_memory_section<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    remember(
        &orch,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Present",
        "An active entry the old run never froze.",
    )
    .await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    approve_without_walking(&orch, run, ids::HTUI_FEAT_3).await;
    let mut blob = run_of(&orch, run)
        .await
        .graph_snapshot
        .expect("the walk created the run with a snapshot");
    assert!(
        blob.as_object_mut()
            .expect("a snapshot is an object")
            .remove("memory")
            .is_some(),
        "the run froze the entry: {blob}"
    );
    assert!(orch.store().set_run_snapshot(run, blob), "the run exists");

    let resumed = orch.resume(run).await.expect("the run is readable");
    let Resume::Walked(rest) = resumed else {
        panic!("a pre-MOD-163 snapshot still hashes to its topology: {resumed:?}");
    };
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "the resume walked to `plan`'s gate"
    );
    let plan = at(&steps_of(&orch, run).await, 1, 1).clone();
    let sections = prompt_sections(&orch, plan.id).await;
    assert!(
        !sections.iter().any(|section| section == "memory"),
        "{sections:?}"
    );
    let text = prompt_text(&orch, plan.id).await;
    assert_eq!(memory_section(&text), None, "{text}");
}

/// MOD-163 D11, D14: a project with no active entry (another project's aside) writes no `memory`
/// row, freezes `None` and stores no `memory` key.
pub(super) async fn a_project_without_memory_writes_no_memory_row<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    remember(
        &orch,
        ids::PROJECT_AGY,
        MemoryKind::Fact,
        "Elsewhere",
        "Another project's note stays in that project.",
    )
    .await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let prd = at(&steps_of(&orch, run).await, 0, 1).clone();
    let sections = prompt_sections(&orch, prd.id).await;
    assert!(
        !sections.iter().any(|section| section == "memory"),
        "{sections:?}"
    );
    assert_eq!(memory_section(&prompt_text(&orch, prd.id).await), None);
    assert_eq!(snapshot_of(&orch, run).await.memory, None);
    let blob = run_of(&orch, run)
        .await
        .graph_snapshot
        .expect("the walk created the run with a snapshot");
    assert!(blob.get("memory").is_none(), "{blob}");
}

// -- MOD-164: the run-end capture step (plan D8, D9, D11) ------------------------------------

/// MOD-164: the model the capture cases' `light_model` names, on `agy`.
pub(super) const LIGHT_MODEL: &str = "light-1";

/// MOD-164: the verify output attempt 1 of `prd` fails with, which the capture's pack shows.
pub(super) const FAILING_OUTPUT: &str =
    "test engine::walks ... FAILED: the sqlx offline data is stale";

/// MOD-164 D7: the `light_model` App row naming `agy` and [`LIGHT_MODEL`].
pub(super) fn set_light_model<O: Orchestrate>(orch: &O) {
    orch.store().set_app_setting(
        "light_model",
        serde_json::json!({ "agent_id": ids::AGENT_AGY, "model": LIGHT_MODEL }),
    );
}

/// `FEAT-3` ungated, `prd` verified with `retry_limit`: attempt 1's verify fails with
/// [`FAILING_OUTPUT`], so the run either retries and walks to `done` (a budget of one or more)
/// or ends `failed` (none).
pub(super) async fn feat_3_retried<O: Orchestrate>(
    orch: &O,
    retry_limit: i32,
    mutate: impl Fn(&mut StepGraphPhase),
) {
    feat_3_gated(orch, Gate::Never, |phase| {
        if phase.name == "prd" {
            phase.retry_limit = retry_limit;
            phase.verify_command = Some("cargo test".to_owned());
        }
        mutate(phase);
    })
    .await;
    let mut report = FakeVerifier::fail(1);
    report.output = FAILING_OUTPUT.to_owned();
    orch.verifier().script_report(report);
}

/// A capture answer of one `gotcha` entry on `subject`, citing block `S1` with `quote`.
pub(super) fn capture_answer(subject: &str, quote: &str) -> String {
    serde_json::json!({
        "entries": [{
            "kind": "gotcha",
            "subject": subject,
            "body": "Run `cargo sqlx prepare` when the offline data goes stale.",
            "evidence": [{ "block": "S1", "quote": quote }],
        }]
    })
    .to_string()
}

/// Scripts the capture session's answer (phase `capture`, attempt 1).
pub(super) fn script_capture<O: Orchestrate>(orch: &O, answer: &str) {
    orch.script(
        htui_core::model::CAPTURE_KEY,
        1,
        ScriptedStep::done_with_output(answer),
    );
}

/// MOD-164 D11: `steps` less the run's capture row, which a run that failed a step ends with
/// (skipped, in a case that sets no light model).
pub(super) fn without_capture(steps: Vec<RunStep>) -> Vec<RunStep> {
    steps
        .into_iter()
        .filter(|step| step.node_key.as_deref() != Some(htui_core::model::CAPTURE_KEY))
        .collect()
}

/// The run's capture rows (D3: role `stage`, `node_key` `capture`).
pub(super) fn capture_rows(steps: &[RunStep]) -> Vec<&RunStep> {
    steps
        .iter()
        .filter(|step| step.node_key.as_deref() == Some(htui_core::model::CAPTURE_KEY))
        .collect()
}

/// The run's one capture row.
///
/// # Panics
/// When the run has none, or more than one.
pub(super) fn capture_row(steps: &[RunStep]) -> RunStep {
    let rows = capture_rows(steps);
    let [row] = rows.as_slice() else {
        panic!("one capture row: {steps:?}");
    };
    (*row).clone()
}

/// Every memory entry of `HTUI`, any state.
pub(super) async fn htui_memory<O: Orchestrate>(orch: &O) -> Vec<MemoryEntry> {
    orch.store()
        .memory_entries(ids::PROJECT_HTUI, None)
        .await
        .expect("MemStore never fails a read")
        .unwrap_or_default()
}

/// The item notes the capture step wrote (`memory capture…`).
pub(super) async fn capture_notes<O: Orchestrate>(orch: &O, item: ItemId) -> Vec<String> {
    notes_of(orch, item)
        .await
        .into_iter()
        .filter(|note| note.starts_with("memory capture"))
        .collect()
}

/// MOD-166 D6: a capture answer of `gotcha` entries, each `(subject, paths, requirements)`,
/// citing block `S1` with [`FAILING_OUTPUT`].
pub(super) fn capture_answer_with(entries: &[(&str, &[&str], &[&str])]) -> String {
    let entries: Vec<serde_json::Value> = entries
        .iter()
        .map(|(subject, paths, requirements)| {
            serde_json::json!({
                "kind": "gotcha",
                "subject": subject,
                "body": "Run `cargo sqlx prepare` when the offline data goes stale.",
                "evidence": [{ "block": "S1", "quote": FAILING_OUTPUT }],
                "paths": paths,
                "requirements": requirements,
            })
        })
        .collect();
    serde_json::json!({ "entries": entries }).to_string()
}

/// `HTUI`'s memory entry on `subject`.
///
/// # Panics
/// When there is none, or more than one.
pub(super) async fn entry_on<O: Orchestrate>(orch: &O, subject: &str) -> MemoryEntry {
    let entries = htui_memory(orch).await;
    let found: Vec<&MemoryEntry> = entries
        .iter()
        .filter(|entry| entry.subject == subject)
        .collect();
    let [entry] = found.as_slice() else {
        panic!("one entry on {subject:?}: {entries:?}");
    };
    (*entry).clone()
}

/// MOD-166 D7: with a repo in scope, a capture pins the paths it names at the run's newest
/// commit (the provenance's `commit`), in the repo that commit is in, asking the isolator which
/// paths that commit holds. The item note is the same as before.
pub(super) async fn a_capture_pins_paths_at_the_runs_newest_commit<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let repo = primary_repo(&orch).await;
    feat_3_retried(&orch, 1, |_| {}).await;
    set_light_model(&orch);
    script_capture(
        &orch,
        &capture_answer_with(&[(
            "Stale offline data",
            &["crates/htui-store/.sqlx", "./crates/htui-store/src/pg.rs"],
            &[],
        )]),
    );
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done, "the retry passed");
    assert_eq!(run_of(&orch, run).await.repo_scope, [repo]);

    let entry = entry_on(&orch, "Stale offline data").await;
    let commit = entry
        .provenance
        .as_ref()
        .and_then(|provenance| provenance.commit.clone())
        .expect("a run with a repo in scope has a newest commit");
    let mut ordered: Vec<RunStep> = steps_of(&orch, run)
        .await
        .into_iter()
        .filter(|step| step.role != StepRole::Stage)
        .collect();
    ordered.sort_by_key(|step| (step.finished_at, step.position, step.attempt));
    let last = ordered.last().expect("the run walked steps");
    let newest = orch
        .store()
        .step_commits(last.id)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find_map(|row| row.after_hash);
    assert_eq!(Some(commit.clone()), newest, "D4: the last step's commit");
    let paths = vec![
        "crates/htui-store/.sqlx".to_owned(),
        "crates/htui-store/src/pg.rs".to_owned(),
    ];
    assert_eq!(
        orch.isolator().paths_at_requests(),
        [(repo, commit.clone(), paths.clone())],
        "D7: the parsed paths, asked at the pinned commit"
    );
    let pin = entry
        .freshness
        .pin
        .expect("the paths survived, so the entry is pinned");
    assert_eq!(
        (pin.repo_id, pin.commit.as_str(), pin.paths),
        (Some(repo), commit.as_str(), paths)
    );
    assert!(entry.freshness.stamps.is_empty(), "no key was named");
    assert_eq!(
        capture_notes(&orch, ids::HTUI_FEAT_3).await,
        ["memory capture: wrote 1 (superseded 0), kept a person's entry 0, dropped 0"],
        "D7: the item note is unchanged"
    );
}

/// MOD-166 D7: a path the pinned commit lacks is dropped from the pin; an entry none of whose
/// paths survive is written unpinned, never dropped.
pub(super) async fn a_capture_drops_missing_paths_and_pins_none_when_none_survive<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    let repo = primary_repo(&orch).await;
    feat_3_retried(&orch, 1, |_| {}).await;
    set_light_model(&orch);
    orch.isolator()
        .missing_paths(["src/gone.rs", "src/also_gone.rs"]);
    script_capture(
        &orch,
        &capture_answer_with(&[
            ("Stale offline data", &["src/gone.rs", "src/kept.rs"], &[]),
            ("Prepare after a rename", &["src/also_gone.rs"], &[]),
        ]),
    );
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    assert_eq!(orch.isolator().paths_at_requests().len(), 2);

    let kept = entry_on(&orch, "Stale offline data").await;
    let pin = kept.freshness.pin.expect("one path survived");
    assert_eq!(
        (pin.repo_id, pin.paths),
        (Some(repo), vec!["src/kept.rs".to_owned()])
    );
    let unpinned = entry_on(&orch, "Prepare after a rename").await;
    assert_eq!(unpinned.freshness.pin, None, "no path survived: no pin");
    assert!(
        unpinned
            .provenance
            .as_ref()
            .is_some_and(|provenance| provenance.commit.is_some()),
        "the provenance still carries the commit"
    );
    assert_eq!(
        capture_notes(&orch, ids::HTUI_FEAT_3).await,
        ["memory capture: wrote 2 (superseded 0), kept a person's entry 0, dropped 0"],
        "{run}"
    );
}

/// MOD-166 D6, D7: the prompt lists the keys the run's item cites with an excerpt, and the
/// entry is stamped with only those of its keys the item cites, at the requirement's version.
pub(super) async fn a_capture_stamps_only_requirements_the_item_cites<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_retried(&orch, 1, |_| {}).await;
    set_light_model(&orch);
    orch.store()
        .cite(
            ids::HTUI_FEAT_3,
            ids::REQ_ENT_1,
            htui_core::model::CitationKind::Addresses,
            None,
        )
        .await
        .expect("both rows exist and the requirement is active");
    script_capture(
        &orch,
        &capture_answer_with(&[("Stale offline data", &[], &["R-ENT-1", "R-STO-1"])]),
    );
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);

    let prompt = prompt_text(&orch, capture_row(&steps_of(&orch, run).await).id).await;
    assert!(
        prompt.contains("R-ENT-1: Every item has a stable key"),
        "the cited key and its excerpt:\n{prompt}"
    );
    assert!(
        !prompt.contains("R-STO-1"),
        "an uncited key is not listed:\n{prompt}"
    );

    let entry = entry_on(&orch, "Stale offline data").await;
    assert_eq!(
        entry.freshness.stamps,
        [htui_core::model::RequirementStamp {
            requirement_id: ids::REQ_ENT_1,
            key: "R-ENT-1".to_owned(),
            version: 2,
        }],
        "`R-STO-1` is not cited by the item"
    );
    assert_eq!(entry.freshness.pin, None, "no repo in scope");
}

/// MOD-166 D7: a run with no step commit (no repo in scope) has no commit to pin at, so the
/// paths it names are never looked up and the entry is written unpinned.
pub(super) async fn a_capture_without_commits_writes_no_pin<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_retried(&orch, 1, |_| {}).await;
    set_light_model(&orch);
    script_capture(
        &orch,
        &capture_answer_with(&[("Stale offline data", &["src/lib.rs"], &[])]),
    );
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    assert!(run_of(&orch, run).await.repo_scope.is_empty());

    let entry = entry_on(&orch, "Stale offline data").await;
    assert_eq!(
        entry
            .provenance
            .as_ref()
            .and_then(|provenance| provenance.commit.clone()),
        None
    );
    assert_eq!(entry.freshness.pin, None);
    assert!(
        orch.isolator().paths_at_requests().is_empty(),
        "no commit: nothing to look up"
    );
}

/// MOD-166 M1 F2 (review M1): a run that committed to two repos asks each of them for an
/// entry's paths, at that repo's newest commit, and pins the repo that keeps the most; a tie
/// goes to the primary, even when its id sorts last. The provenance's `commit` keeps its meaning
/// (D4).
pub(super) async fn a_capture_pins_the_repo_that_keeps_the_most_paths<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    // The primary takes the larger id, so a tie that fell back to id order would pick `docs`.
    let mut by_id = [RepoId::new(), RepoId::new()];
    by_id.sort();
    let [docs, htui] = by_id;
    for (id, name, is_primary) in [(htui, "htui", true), (docs, "docs", false)] {
        orch.store()
            .create_repo(NewRepo {
                id,
                project_id: ids::PROJECT_HTUI,
                name: name.to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
                is_primary,
                vcs: Vcs::Git,
            })
            .await
            .expect("the demo project has no repo yet");
    }
    assert!(htui > docs, "the primary's id sorts after the other repo's");
    feat_3_retried(&orch, 1, |_| {}).await;
    touch(&orch, ids::HTUI_FEAT_3, &["htui:src/**", "docs:guide/**"]).await;
    set_light_model(&orch);
    orch.isolator()
        .missing_paths_in(htui, ["guide/a.md", "guide/b.md"]);
    orch.isolator().missing_paths_in(docs, ["src/lib.rs"]);
    script_capture(
        &orch,
        &capture_answer_with(&[
            (
                "Stale offline data",
                &["src/lib.rs", "guide/a.md", "guide/b.md"],
                &[],
            ),
            ("Prepare after a rename", &["README.md"], &[]),
        ]),
    );
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done, "the retry passed");
    let mut scope = run_of(&orch, run).await.repo_scope;
    scope.sort();
    let mut both = vec![htui, docs];
    both.sort();
    assert_eq!(scope, both);

    let mut ordered: Vec<RunStep> = steps_of(&orch, run)
        .await
        .into_iter()
        .filter(|step| step.role != StepRole::Stage)
        .collect();
    ordered.sort_by_key(|step| (step.finished_at, step.position, step.attempt));
    let mut newest: std::collections::BTreeMap<RepoId, String> = std::collections::BTreeMap::new();
    let mut provenance = None;
    for step in ordered.iter().rev() {
        for row in orch
            .store()
            .step_commits(step.id)
            .await
            .expect("MemStore never fails a read")
        {
            if let Some(hash) = row.after_hash {
                provenance.get_or_insert_with(|| hash.clone());
                newest.entry(row.repo_id).or_insert(hash);
            }
        }
    }
    assert_eq!(
        newest.len(),
        2,
        "the run committed to both repos: {newest:?}"
    );

    let entry = entry_on(&orch, "Stale offline data").await;
    assert_eq!(
        entry
            .provenance
            .as_ref()
            .and_then(|provenance| provenance.commit.clone()),
        provenance,
        "D4: the provenance's commit is the newest step's first"
    );
    let pin = entry.freshness.pin.expect("docs keeps two of the paths");
    assert_eq!(
        (pin.repo_id, pin.commit.as_str(), pin.paths),
        (
            Some(docs),
            newest[&docs].as_str(),
            vec!["guide/a.md".to_owned(), "guide/b.md".to_owned()]
        )
    );
    let tie = entry_on(&orch, "Prepare after a rename").await;
    let pin = tie.freshness.pin.expect("both repos keep the path");
    assert_eq!(
        (pin.repo_id, pin.commit.as_str()),
        (Some(htui), newest[&htui].as_str()),
        "a tie goes to the primary repo"
    );
    let asked: std::collections::BTreeSet<(RepoId, String)> = orch
        .isolator()
        .paths_at_requests()
        .into_iter()
        .map(|(repo, commit, _)| (repo, commit))
        .collect();
    assert_eq!(
        asked,
        newest
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>(),
        "each repo asked at its own newest commit"
    );
}

/// MOD-166 M1 F2 (review L12): an `Err` from the isolator's `paths_at` means no pin; the entry
/// is written and the capture succeeds.
pub(super) async fn a_capture_whose_paths_lookup_fails_writes_no_pin<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    feat_3_retried(&orch, 1, |_| {}).await;
    set_light_model(&orch);
    orch.isolator().paths_at_error("git cat-file failed");
    script_capture(
        &orch,
        &capture_answer_with(&[("Stale offline data", &["src/lib.rs"], &[])]),
    );
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    assert_eq!(orch.isolator().paths_at_requests().len(), 1);

    let entry = entry_on(&orch, "Stale offline data").await;
    assert_eq!(entry.freshness.pin, None, "an isolator error is no pin");
    assert_eq!(
        capture_row(&steps_of(&orch, run).await).status,
        StepStatus::Done
    );
    assert_eq!(
        capture_notes(&orch, ids::HTUI_FEAT_3).await,
        ["memory capture: wrote 1 (superseded 0), kept a person's entry 0, dropped 0"]
    );
}

/// MOD-166 M1 F2 (review store M1, L7; D7): a pin the store refuses never fails the capture:
/// the entry is written again without one.
pub(super) async fn a_capture_whose_pin_is_refused_writes_the_entry_unpinned<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    primary_repo(&orch).await;
    feat_3_retried(&orch, 1, |_| {}).await;
    set_light_model(&orch);
    // A path the store's pin check refuses (not normalised).
    orch.isolator().script_paths_at(["../outside.rs"]);
    script_capture(
        &orch,
        &capture_answer_with(&[("Stale offline data", &["src/lib.rs"], &[])]),
    );
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);

    let entry = entry_on(&orch, "Stale offline data").await;
    assert_eq!(entry.freshness.pin, None, "the refused pin is dropped");
    assert!(
        entry
            .provenance
            .as_ref()
            .is_some_and(|provenance| provenance.commit.is_some()),
        "the provenance still carries the commit"
    );
    assert_eq!(
        capture_row(&steps_of(&orch, run).await).status,
        StepStatus::Done
    );
    assert_eq!(
        capture_notes(&orch, ids::HTUI_FEAT_3).await,
        ["memory capture: wrote 1 (superseded 0), kept a person's entry 0, dropped 0"]
    );
}

/// MOD-164 D9: a run with no failed step, no retry, no failed verify and no rejection owes no
/// capture: no row and no note, though the switch is on and a light model is set.
pub(super) async fn a_clean_run_writes_no_capture_row<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    set_light_model(&orch);
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    let capture = snapshot_of(&orch, run)
        .await
        .capture
        .expect("the switch defaults on, so the snapshot freezes a capture");
    assert_eq!(
        capture.model.map(|model| (model.agent_id, model.model)),
        Some((ids::AGENT_AGY, LIGHT_MODEL.to_owned())),
        "D8: the light model frozen at `StartRun`"
    );
    let steps = steps_of(&orch, run).await;
    assert!(capture_rows(&steps).is_empty(), "{steps:?}");
    assert!(capture_notes(&orch, ids::HTUI_FEAT_3).await.is_empty());
}

/// MOD-164 D11: verify fails, the retry passes, and the capture writes one entry citing the
/// failing attempt's block, stamped with the run's provenance, the light model its row ran on.
pub(super) async fn a_retried_run_captures_an_entry_with_provenance<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_retried(&orch, 1, |_| {}).await;
    set_light_model(&orch);
    script_capture(&orch, &capture_answer("Stale offline data", FAILING_OUTPUT));
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done, "the retry passed");
    assert_eq!(run_of(&orch, run).await.failure, None);

    let steps = steps_of(&orch, run).await;
    let failing = at(&steps, 0, 1).clone();
    assert_eq!(failing.verify_outcome, Some(VerifyOutcome::Fail));
    let capture = capture_row(&steps);
    assert_eq!(
        (
            capture.role,
            capture.position,
            capture.attempt,
            capture.phase_name.as_str(),
            capture.status,
            capture.agent_id,
            capture.model.as_deref(),
        ),
        (
            StepRole::Stage,
            htui_core::model::CAPTURE_POSITION,
            1,
            htui_core::model::CAPTURE_KEY,
            StepStatus::Done,
            Some(ids::AGENT_AGY),
            Some(LIGHT_MODEL),
        ),
        "D11 step 4: the capture row runs on the frozen light model"
    );
    let prompt = prompt_text(&orch, capture.id).await;
    assert!(
        prompt.contains(FAILING_OUTPUT),
        "the pack shows the failing output:\n{prompt}"
    );

    let entries = htui_memory(&orch).await;
    let [entry] = entries.as_slice() else {
        panic!("one entry: {entries:?}");
    };
    assert_eq!(
        (entry.source, entry.kind, entry.subject.as_str()),
        (
            htui_core::model::MemorySource::Run,
            MemoryKind::Gotcha,
            "Stale offline data"
        )
    );
    let provenance = entry
        .provenance
        .as_ref()
        .expect("a run's entry has provenance");
    assert_eq!(
        (
            provenance.run_id,
            provenance.step_id,
            provenance.item_id,
            provenance.agent_id,
            provenance.model.as_deref(),
        ),
        (
            Some(run),
            Some(capture.id),
            Some(ids::HTUI_FEAT_3),
            Some(ids::AGENT_AGY),
            Some(LIGHT_MODEL),
        )
    );
    let evidence = entry.evidence.as_ref().expect("a run's entry has evidence");
    assert_eq!(
        evidence
            .citations
            .iter()
            .map(|citation| (citation.step_id, citation.quote.as_str()))
            .collect::<Vec<_>>(),
        [(failing.id, FAILING_OUTPUT)],
        "the document cites the failing block"
    );
    assert_eq!(
        capture_notes(&orch, ids::HTUI_FEAT_3).await,
        ["memory capture: wrote 1 (superseded 0), kept a person's entry 0, dropped 0"]
    );
}

/// MOD-164 D11 step 3: no light model, so the capture row is created and passed `skipped` with
/// its reason, no session runs and no item note is written.
pub(super) async fn a_capture_without_a_light_model_is_skipped_on_its_row<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_retried(&orch, 1, |_| {}).await;
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    assert_eq!(
        snapshot_of(&orch, run)
            .await
            .capture
            .map(|capture| capture.model),
        Some(None),
        "on, with no model"
    );
    let capture = capture_row(&steps_of(&orch, run).await);
    assert_eq!(
        (
            capture.status,
            capture.gate_outcome,
            capture.gate_note.as_deref(),
            capture.agent_id,
        ),
        (
            StepStatus::Done,
            Some(GateOutcome::Skipped),
            Some("skipped: no light model configured"),
            None,
        )
    );
    assert!(
        orch.spec_for(&session(htui_core::model::CAPTURE_KEY, 0))
            .is_none(),
        "no capture session"
    );
    assert!(htui_memory(&orch).await.is_empty());
    assert!(capture_notes(&orch, ids::HTUI_FEAT_3).await.is_empty());
}

/// MOD-164 D8: the project's switch off freezes no capture, and the retried run writes no row.
pub(super) async fn capture_off_writes_no_row<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_retried(&orch, 1, |_| {}).await;
    set_light_model(&orch);
    let mut settings = orch
        .store()
        .project_settings(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read")
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    settings["memory_capture"] = serde_json::json!(false);
    orch.store()
        .set_project_settings(ids::PROJECT_HTUI, settings);
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    assert_eq!(snapshot_of(&orch, run).await.capture, None);
    let steps = steps_of(&orch, run).await;
    assert!(capture_rows(&steps).is_empty(), "{steps:?}");
    assert!(htui_memory(&orch).await.is_empty());
}

/// MOD-164 D11 step 6: an answer that is not the expected JSON (the fake's unscripted
/// `scripted output`) fails the capture row with its reason and an item note; the run stays
/// `done`.
pub(super) async fn a_failed_capture_leaves_the_run_done<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_retried(&orch, 1, |_| {}).await;
    set_light_model(&orch);
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    let row = run_of(&orch, run).await;
    assert_eq!((row.status, row.failure), (RunStatus::Done, None));
    let capture = capture_row(&steps_of(&orch, run).await);
    assert_eq!(capture.status, StepStatus::Failed);
    let reason = capture
        .gate_note
        .expect("a failed capture names its reason");
    assert!(reason.contains("not the expected JSON"), "{reason}");
    assert_eq!(
        capture_notes(&orch, ids::HTUI_FEAT_3).await,
        [format!("memory capture failed: {reason}")]
    );
    assert!(htui_memory(&orch).await.is_empty());
}

/// MOD-164 D11: a run that fails (no retry budget) still captures, through the gate's own end,
/// and its status and failure are not moved.
pub(super) async fn a_failed_run_still_captures_and_stays_failed<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_retried(&orch, 0, |_| {}).await;
    set_light_model(&orch);
    script_capture(&orch, &capture_answer("Stale offline data", FAILING_OUTPUT));
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Failed);
    let row = run_of(&orch, run).await;
    assert_eq!(
        (row.status, row.failure.as_deref()),
        (RunStatus::Failed, Some("verify_outcome: fail"))
    );
    let capture = capture_row(&steps_of(&orch, run).await);
    assert_eq!(capture.status, StepStatus::Done);
    let entries = htui_memory(&orch).await;
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert!(
        capture
            .finished_at
            .zip(row.finished_at)
            .is_some_and(|(step, run)| step <= run),
        "the run's finish is its last write"
    );
}

/// MOD-164 D11: a cancelled run never captures, whatever its steps owe.
pub(super) async fn a_cancelled_run_never_captures<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_retried(&orch, 1, |phase| {
        if phase.name == "plan" {
            phase.gate = Gate::Always;
        }
    })
    .await;
    set_light_model(&orch);
    script_capture(&orch, &capture_answer("Stale offline data", FAILING_OUTPUT));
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
    assert!(capture_rows(&steps).is_empty(), "{steps:?}");
    assert!(htui_memory(&orch).await.is_empty());
}

/// MOD-164 D11 (cancel during capture): a cancel that reaches the live capture session ends the
/// walk `Cancelled` with nothing written; the cancel path then cancels the capture row with the
/// run.
pub(super) async fn a_cancel_during_capture_cancels_the_capture_row<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_retried(&orch, 1, |_| {}).await;
    set_light_model(&orch);
    script_capture(&orch, &capture_answer("Stale offline data", FAILING_OUTPUT));
    let hold = orch.hold_sessions(&[(htui_core::model::CAPTURE_KEY, 1)]);
    let run = orch
        .enqueue(ids::HTUI_FEAT_3)
        .await
        .expect("the graph resolves");
    let cancel = async {
        within(hold.live(1), "the capture session held").await;
        orch.cancel_walks(std::time::Duration::from_millis(10));
    };
    let (result, ()) = tokio::join!(orch.claim(run), cancel);
    assert!(
        matches!(&result, Err(EngineError::Cancelled { run: cancelled }) if *cancelled == run),
        "{result:?}"
    );
    assert_eq!(
        capture_row(&steps_of(&orch, run).await).status,
        StepStatus::Running,
        "the cancelled walk settles nothing"
    );
    orch.dispatch(Command::CancelRun { run })
        .await
        .expect("the run is cancellable");
    assert_eq!(run_of(&orch, run).await.status, RunStatus::Cancelled);
    assert_eq!(
        capture_row(&steps_of(&orch, run).await).status,
        StepStatus::Cancelled
    );
    assert!(htui_memory(&orch).await.is_empty());
}

/// MOD-164 D10: a citation whose quote is not in the block it names drops its entry; the
/// capture still succeeds, writes nothing and says why.
pub(super) async fn a_capture_citing_text_not_in_the_pack_writes_nothing<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_retried(&orch, 1, |_| {}).await;
    set_light_model(&orch);
    script_capture(
        &orch,
        &capture_answer("Stale offline data", "a sentence the pack never showed"),
    );
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    assert_eq!(
        capture_row(&steps_of(&orch, run).await).status,
        StepStatus::Done
    );
    assert!(htui_memory(&orch).await.is_empty());
    assert_eq!(
        capture_notes(&orch, ids::HTUI_FEAT_3).await,
        [
            "memory capture: wrote 0 (superseded 0), kept a person's entry 0, dropped 1 \
             (quote_not_found)"
        ]
    );
}

/// MOD-164 D4: a person's live entry on the subject is never replaced; the capture keeps it and
/// says so.
pub(super) async fn a_person_entry_on_the_subject_is_kept_and_noted<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_retried(&orch, 1, |_| {}).await;
    set_light_model(&orch);
    let person = remember(
        &orch,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Stale offline data",
        "A person wrote this first.",
    )
    .await;
    script_capture(&orch, &capture_answer("Stale offline data", FAILING_OUTPUT));
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    assert_eq!(
        capture_row(&steps_of(&orch, run).await).status,
        StepStatus::Done
    );
    assert_eq!(
        htui_memory(&orch)
            .await
            .iter()
            .map(|entry| (entry.id, entry.source, entry.state, entry.version))
            .collect::<Vec<_>>(),
        [(person.id, person.source, person.state, person.version)],
        "the person's entry stands, alone and unedited"
    );
    assert_eq!(
        capture_notes(&orch, ids::HTUI_FEAT_3).await,
        ["memory capture: wrote 0 (superseded 0), kept a person's entry 1, dropped 0"]
    );
}

/// MOD-164 D11 step 1 and recovery: a crash during the capture session leaves its row
/// `running`; the adopter's walk interrupts it, never re-runs it, and finishes the run.
pub(super) async fn a_crash_during_capture_interrupts_it_and_finishes_the_run<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_retried(&orch, 1, |_| {}).await;
    set_light_model(&orch);
    script_capture(&orch, &capture_answer("Stale offline data", FAILING_OUTPUT));
    let stalled = orch.stall_after_done(htui_core::model::CAPTURE_KEY, 1, None, false);
    let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;
    assert_eq!(
        capture_row(&steps_of(&orch, run).await).status,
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
    let capture = capture_row(&steps_of(&other, run).await);
    assert_eq!(
        capture.status,
        StepStatus::Failed,
        "interrupted, not re-run"
    );
    assert!(
        capture
            .gate_note
            .as_deref()
            .is_some_and(|note| note.starts_with("interrupted")),
        "{capture:?}"
    );
    assert!(htui_memory(&other).await.is_empty(), "never re-run");
}

/// MOD-164 D8: a snapshot written before MOD-164 has no `capture` key: the run resumes and ends
/// without a capture row, though its steps owe one and the switch is on now.
pub(super) async fn an_older_snapshot_without_capture_never_captures<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_retried(&orch, 1, |phase| {
        if phase.name == "plan" {
            phase.gate = Gate::Always;
        }
    })
    .await;
    set_light_model(&orch);
    script_capture(&orch, &capture_answer("Stale offline data", FAILING_OUTPUT));
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1))
    );
    let mut blob = run_of(&orch, run)
        .await
        .graph_snapshot
        .expect("the walk created the run with a snapshot");
    assert!(
        blob.as_object_mut()
            .expect("a snapshot is an object")
            .remove("capture")
            .is_some(),
        "the run froze a capture: {blob}"
    );
    assert!(orch.store().set_run_snapshot(run, blob), "the run exists");

    let rest = approve(&orch, run, 1).await;
    assert_eq!(rest.run, RunStatus::Done);
    let steps = steps_of(&orch, run).await;
    assert!(capture_rows(&steps).is_empty(), "{steps:?}");
    assert!(htui_memory(&orch).await.is_empty());
}

/// MOD-164 F1: FEAT-3 on the diamond with `plan` and `implement` out of retries: `plan`'s
/// session writes no output, and `implement`'s verify fails with [`FAILING_OUTPUT`] (`prd`'s
/// passes). Either fails the run; a light model is set and the capture's answer cites the
/// failing verify.
pub(super) async fn diamond_failing_both_branches<O: Orchestrate>(orch: &O) {
    feat_3_graph(orch, DIAMOND, |phase| match phase.name.as_str() {
        "plan" => phase.retry_limit = 0,
        "implement" => {
            phase.retry_limit = 0;
            phase.verify_command = Some("cargo test".to_owned());
        }
        _ => {}
    })
    .await;
    orch.script("plan", 1, ScriptedStep::done_without_output());
    // `prd`'s verify (FEAT-3 seeds one) passes; `implement`'s is the next.
    orch.verifier().script_report(FakeVerifier::pass());
    let mut report = FakeVerifier::fail(1);
    report.output = FAILING_OUTPUT.to_owned();
    orch.verifier().script_report(report);
    set_light_model(orch);
    script_capture(orch, &capture_answer("Stale offline data", FAILING_OUTPUT));
}

/// Yields long enough for every live node future of a walk to run until it next waits.
pub(super) async fn settle_down() {
    for _ in 0..256 {
        tokio::task::yield_now().await;
    }
}

/// MOD-164 F1 (review H1): a capture under an already-cut walk still finishes the run. On the
/// diamond, `plan`'s failing settle meets a store fault and raises, which cuts the walk while
/// `implement` is suspended past its session. Woken with no output, `implement` fails the run,
/// and its capture drives on the run's own control, not the cut walk's: the capture row settles,
/// the run ends `failed`, and the cut `plan` row is cancelled.
pub(super) async fn a_capture_after_a_walk_cut_still_finishes_the_run<H: CaseHarness>(harness: &H) {
    use htui_core::store::mem::MemFault;

    let orch = harness.fresh();
    diamond_failing_both_branches(&orch).await;
    let plan = orch.hold_sessions(&[("plan", 1)]);
    let (suspended, wake) = orch.suspend_after_done("implement", 1, None);

    let meddle = async {
        within(
            async { tokio::join!(plan.live(1), suspended.notified()) },
            "`plan` live and `implement` suspended",
        )
        .await;
        let run = feat_3_run(&orch).await.expect("the run exists");
        let row = latest_row(&steps_of(&orch, run).await, 1)
            .expect("`plan` runs")
            .id;
        orch.store().set_fault(MemFault::TransitionStep(row), true);
        plan.release();
        // `plan`'s failing settle raises on the fault, and the walk is cut.
        settle_down().await;
        orch.store().set_fault(MemFault::TransitionStep(row), false);
        wake.notify_one();
    };
    let (outcome, ()) = within(
        async {
            tokio::join!(
                orch.dispatch(Command::StartRun {
                    item: ids::HTUI_FEAT_3,
                    mode: RunMode::Manual,
                    repo_scope: None,
                    workspace: None,
                    on: None,
                }),
                meddle
            )
        },
        "the end",
    )
    .await;
    let run = feat_3_run(&orch).await.expect("the run exists");
    let row = run_of(&orch, run).await;
    assert_eq!(
        (row.status, row.failure.as_deref()),
        (RunStatus::Failed, Some("missing_output")),
        "the run is finished: {outcome:?}"
    );
    assert!(
        matches!(
            &outcome,
            Ok(CommandOutcome::Started { rest, .. })
                if rest.run == RunStatus::Failed && rest.position == Some(2)
        ),
        "the terminal rest wins over `plan`'s error: {outcome:?}"
    );
    let steps = steps_of(&orch, run).await;
    let capture = capture_row(&steps);
    assert_eq!(capture.status, StepStatus::Done, "{capture:?}");
    assert_eq!(
        latest_row(&steps, 1).map(|step| step.status),
        Some(StepStatus::Cancelled),
        "the cut `plan` row is cancelled"
    );
}

/// MOD-164 F1 (review H2): a live capture is the run's end. `implement`'s verify fails the run
/// while `plan` is suspended past its session; the capture's session is held, and `plan`, woken,
/// fails meanwhile. It neither interrupts the live capture nor finishes the run under it: the run
/// stays `running` until the capture is released, which then settles `done` on its one row with
/// its entry written, and the run is finished once, with `implement`'s failure.
pub(super) async fn a_sibling_ending_during_a_live_capture_leaves_it_be<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    diamond_failing_both_branches(&orch).await;
    let implement = orch.hold_sessions(&[("implement", 1)]);
    let capture = orch.hold_sessions(&[(htui_core::model::CAPTURE_KEY, 1)]);
    let (suspended, wake) = orch.suspend_after_done("plan", 1, None);

    let meddle = async {
        within(
            async { tokio::join!(implement.live(1), suspended.notified()) },
            "`implement` live and `plan` suspended",
        )
        .await;
        implement.release();
        within(capture.live(1), "the capture session held").await;
        wake.notify_one();
        settle_down().await;
        let run = feat_3_run(&orch).await.expect("the run exists");
        assert_eq!(
            run_of(&orch, run).await.status,
            RunStatus::Running,
            "nothing finishes the run under its live capture"
        );
        let steps = steps_of(&orch, run).await;
        assert_eq!(
            capture_row(&steps).status,
            StepStatus::Running,
            "the live capture is not interrupted"
        );
        capture.release();
    };
    let ((run, rest), ()) = within(
        async { tokio::join!(start(&orch, ids::HTUI_FEAT_3), meddle) },
        "the end",
    )
    .await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::Failed, Some(2)),
        "{rest:?}"
    );
    let row = run_of(&orch, run).await;
    assert_eq!(
        (row.status, row.failure.as_deref()),
        (RunStatus::Failed, Some("verify_outcome: fail")),
        "finished once, by `implement`"
    );
    let capture = capture_row(&steps_of(&orch, run).await);
    assert_eq!(capture.status, StepStatus::Done, "{capture:?}");
    assert_eq!(htui_memory(&orch).await.len(), 1);
    assert!(
        capture
            .finished_at
            .zip(row.finished_at)
            .is_some_and(|(step, run)| step <= run),
        "the run's finish is its last write"
    );
}

/// MOD-164 F1 (review: the capture's cut admits nothing): a live capture ends the walk's
/// admission. On `prd → plan → review` beside `implement`, `implement`'s verify fails the run
/// while `plan` is suspended past its session; the capture's session is held, and `plan`, woken
/// with its document written, settles `done` meanwhile. Its successor `review` is never admitted:
/// no row is created for it, during the capture or after, and the run ends `failed` once.
pub(super) async fn a_live_capture_admits_nothing_new<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_graph(&orch, CHAIN_AND_SINK, |phase| match phase.name.as_str() {
        "plan" => phase.output_kind = "plan".to_owned(),
        "implement" => {
            phase.retry_limit = 0;
            phase.verify_command = Some("cargo test".to_owned());
        }
        _ => {}
    })
    .await;
    // `prd`'s verify (FEAT-3 seeds one) passes; `implement`'s is the next.
    orch.verifier().script_report(FakeVerifier::pass());
    let mut report = FakeVerifier::fail(1);
    report.output = FAILING_OUTPUT.to_owned();
    orch.verifier().script_report(report);
    set_light_model(&orch);
    script_capture(&orch, &capture_answer("Stale offline data", FAILING_OUTPUT));
    let implement = orch.hold_sessions(&[("implement", 1)]);
    let capture = orch.hold_sessions(&[(htui_core::model::CAPTURE_KEY, 1)]);
    let (suspended, wake) = orch.suspend_after_done("plan", 1, None);

    let meddle = async {
        within(
            async { tokio::join!(implement.live(1), suspended.notified()) },
            "`implement` live and `plan` suspended",
        )
        .await;
        implement.release();
        within(capture.live(1), "the capture session held").await;
        let run = feat_3_run(&orch).await.expect("the run exists");
        let plan = latest_row(&steps_of(&orch, run).await, 1)
            .expect("`plan` runs")
            .clone();
        orch.author(ids::HTUI_FEAT_3, &plan, "plan", "the plan, written")
            .await
            .expect("the document is written");
        wake.notify_one();
        within(
            until_steps(&orch, run, |steps| {
                latest_row(steps, 1).is_some_and(|step| step.status == StepStatus::Done)
            }),
            "`plan` settled done",
        )
        .await;
        settle_down().await;
        let steps = steps_of(&orch, run).await;
        assert!(
            latest_row(&steps, 3).is_none(),
            "the capture's cut admits nothing: {steps:?}"
        );
        capture.release();
    };
    let ((run, rest), ()) = within(
        async { tokio::join!(start(&orch, ids::HTUI_FEAT_3), meddle) },
        "the end",
    )
    .await;
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::Failed, Some(2)),
        "{rest:?}"
    );
    let row = run_of(&orch, run).await;
    assert_eq!(
        (row.status, row.failure.as_deref()),
        (RunStatus::Failed, Some("verify_outcome: fail")),
        "finished once, by `implement`"
    );
    let steps = steps_of(&orch, run).await;
    assert!(
        latest_row(&steps, 3).is_none(),
        "`review` was never admitted: {steps:?}"
    );
    assert_eq!(
        latest_row(&steps, 1).map(|step| step.status),
        Some(StepStatus::Done),
        "`plan` kept its own settle"
    );
    assert_eq!(capture_row(&steps).status, StepStatus::Done);
    assert_eq!(htui_memory(&orch).await.len(), 1);
}
