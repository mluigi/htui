//! Phase and project skills: rendering, attachments by level and the judge's skills.

use super::*;

/// The `(name, level, version, position, activation)` of each candidate, in order.
fn skill_rows(
    skills: &[htui_core::model::BoundSkill],
) -> Vec<(
    String,
    htui_core::model::BindingLevel,
    Option<i32>,
    i32,
    htui_core::model::Activation,
)> {
    skills
        .iter()
        .map(|skill| {
            (
                skill.name.clone(),
                skill.level,
                skill.version,
                skill.position,
                skill.activation,
            )
        })
        .collect()
}

/// Every `<section name="skills">` block of an assembled text, closing tag included, in order.
/// A judge's text can hold two: the replayed candidate prompt inside `{{task}}` carries the
/// candidate phase's own, and a judge body that places `{{skills}}` renders the judged phase's.
fn skills_sections(text: &str) -> Vec<&str> {
    const OPEN: &str = "<section name=\"skills\">";
    const CLOSE: &str = "</section>";
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(OPEN) {
        let tail = &rest[start..];
        let end = tail.find(CLOSE).expect("a skills section closes") + CLOSE.len();
        found.push(&tail[..end]);
        rest = &tail[end..];
    }
    found
}

/// `implement`'s assembled prompt through `phase_spec`, the path stage 3 takes.
async fn implement_prompt(
    harness: &Harness,
    row: &htui_core::model::Run,
    snapshot: &GraphSnapshot,
    prd: &htui_core::model::RunStep,
) -> (
    htui_core::prompt::PromptSpec,
    htui_core::prompt::AssembledPrompt,
) {
    harness_engine!(harness.orch, engine);
    let implement = snapshot
        .phases
        .iter()
        .find(|phase| phase.name == "implement")
        .expect("the feature graph has an implement phase");
    let spec = engine
        .phase_spec(
            row,
            snapshot,
            prd,
            implement,
            row.item_id.expect("an item's run"),
            false,
            false,
        )
        .await
        .expect("the spec is built")
        .expect("not strict: no input is refused");
    let assembled = htui_core::prompt::assemble(&spec, &htui_core::scrub::MinimalScrubber::new([]))
        .expect("the demo `implement` assembles");
    (spec, assembled)
}

/// MOD-9 D44: a phase step reads its global, project and phase attachments, most specific
/// winning: `implement`'s phase-level `rust-style` pinned to v1 beats the project's unpinned
/// one (v2), and `tests` comes from the project (`pg_criteria.rs`' phase answer).
#[tokio::test]
async fn a_phase_step_renders_its_phase_and_project_skills() {
    use htui_core::model::{Activation, BindingLevel, ChoiceReason};

    let harness = Harness::new().await;
    let (row, snapshot, prd) = skills_prologue(&harness).await;
    let (spec, assembled) = implement_prompt(&harness, &row, &snapshot, &prd).await;

    assert_eq!(
        skill_rows(&spec.skills),
        vec![
            (
                "tests".to_owned(),
                BindingLevel::Project,
                Some(1),
                0,
                Activation::Always
            ),
            (
                "rust-style".to_owned(),
                BindingLevel::Phase,
                Some(1),
                2,
                Activation::Always
            ),
        ],
        "the phase's pin wins over the project's attachment of the same skill"
    );
    assert!(
        assembled
            .text
            .contains("<skill name=\"rust-style\" version=\"1\">"),
        "the phase-pinned version renders: {}",
        assembled.text
    );
    assert!(
        !assembled
            .text
            .contains("<skill name=\"rust-style\" version=\"2\">"),
        "and the project's latest does not"
    );
    assert_eq!(
        choice_rows(&assembled.trim.skill_choices),
        vec![
            ("tests".to_owned(), Some(1), true, ChoiceReason::Always),
            ("rust-style".to_owned(), Some(1), true, ChoiceReason::Always),
        ]
    );
    assert!(
        !spec.notes.iter().any(|note| note.starts_with("skills:")),
        "a live phase of a live graph needs no note: {:?}",
        spec.notes
    );
}

/// The seq-0 `prompt` payload's `(text, digest)`, the step's `prompt_digest`, and the step's
/// prompt re-assembled along `assemble_prompt`'s path — stage 3's own, whose `digest` is what
/// `set_step_prompt` wrote before the session — for the one step `started` parks.
/// `MemStore` keeps no history of the column the recorder overwrites, so the pre-flight
/// digest is recomputed; the caller's text equality is what proves it is the same prompt.
async fn recorded_prompt(
    harness: &Harness,
) -> (
    String,
    String,
    Option<String>,
    htui_core::prompt::AssembledPrompt,
) {
    let (run, step) = started(harness).await;
    let step_row = harness
        .orch
        .steps(run)
        .await
        .into_iter()
        .find(|row| row.id == step)
        .expect("the parked step");
    let prompt_digest = step_row.prompt_digest.clone();
    let row = harness.orch.run(run).await;
    let snapshot = snapshot_of(harness, run).await;
    let phase = snapshot
        .phases
        .iter()
        .find(|phase| phase.name == step_row.phase_name)
        .expect("the parked step's phase");
    let item = row.item_id.expect("an item's run");
    harness_engine!(harness.orch, engine);
    // Stage 3's `assemble_prompt`, step by step, as it stood before the session: the step's
    // own output document did not exist yet, so it is not an input of the pre-flight prompt.
    let mut spec = engine
        .phase_spec(&row, &snapshot, &step_row, phase, item, true, false)
        .await
        .expect("the spec is built")
        .expect("the parked phase requires nothing missing");
    spec.documents
        .retain(|document| document.kind != phase.output_kind);
    engine
        .with_excerpts(&row, &step_row, item, &mut spec)
        .await
        .expect("the excerpt pass runs");
    let preflight = htui_core::prompt::assemble(&spec, engine.parts.scrubber)
        .expect("the demo phase prompt assembles");
    let payload = harness
        .orch
        .store
        .step_events(step)
        .await
        .expect("MemStore never fails a read")
        .expect("the step has a log")
        .into_iter()
        .find(|event| event.seq == 0 && event.kind == htui_core::model::EventKind::Prompt)
        .expect("the prompt opens the log")
        .payload;
    let field = |key: &str| {
        payload[key]
            .as_str()
            .unwrap_or_else(|| panic!("the payload carries `{key}`"))
            .to_owned()
    };
    (field("text"), field("digest"), prompt_digest, preflight)
}

/// MOD-33 D271, ANA-5 §12 criterion 11: a box-bearing phase step's `prompt_digest` — the
/// recorder's, over the digest text — is stage 3's pre-flight digest and the payload's
/// `digest`, and not the hash of the text sent; and a box whose hostname differs records the
/// same digest.
#[tokio::test]
async fn a_step_digest_is_the_payload_digest_and_not_the_sent_text_hash() {
    let first = Harness::new().await;
    let (text, digest, prompt_digest, preflight) = recorded_prompt(&first).await;
    assert_eq!(
        preflight.text, text,
        "the re-assembly is the prompt the session was sent"
    );
    assert_eq!(
        prompt_digest.as_deref(),
        Some(preflight.digest.as_str()),
        "criterion 11: the recorder's digest is stage 3's pre-flight one"
    );
    assert_eq!(digest, preflight.digest, "the payload carries it too");
    assert_ne!(
        digest,
        htui_core::prompt::digest::sha256_hex(&text),
        "the digest is over the digest text, not the sent text"
    );
    assert!(text.contains("hostname: DESKTOP-HTUI\n"), "{text}");

    // Plan delta 4: the same demo world on a box with another hostname, no `fake.rs` edit.
    let mut orch = FakeOrchestrator::demo();
    let mut data = htui_core::fixtures::demo_data();
    data.boxes
        .iter_mut()
        .find(|row| row.id == ids::BOX)
        .expect("the demo box")
        .hostname = "a-much-longer-build-host.example.internal".to_owned();
    orch.store = MemStore::from_demo(data).with_clock(std::sync::Arc::new(orch.clock.clone()));
    let second = Harness { orch };
    let (other_text, other_digest, other_prompt_digest, other_preflight) =
        recorded_prompt(&second).await;
    assert_eq!(other_preflight.text, other_text);
    assert_eq!(other_preflight.digest, preflight.digest);
    assert!(
        other_text.contains("hostname: a-much-longer-build-host.example.internal\n"),
        "{other_text}"
    );
    assert_ne!(text, other_text);
    assert_eq!(other_prompt_digest, prompt_digest);
    assert_eq!(other_digest, digest);
}

/// MOD-9 D44: a phase with no phase-level attachment sees the project's, with no note.
#[tokio::test]
async fn a_non_implement_phase_renders_project_skills_only() {
    use htui_core::model::{Activation, BindingLevel};

    let harness = Harness::new().await;
    let (row, snapshot, prd) = skills_prologue(&harness).await;
    harness_engine!(harness.orch, engine);
    assert_eq!(snapshot.phases[0].name, "prd");
    let spec = engine
        .phase_spec(
            &row,
            &snapshot,
            &prd,
            &snapshot.phases[0],
            ids::HTUI_FEAT_3,
            true,
            false,
        )
        .await
        .expect("the spec is built")
        .expect("`prd` requires nothing");
    assert_eq!(
        skill_rows(&spec.skills),
        vec![
            (
                "tests".to_owned(),
                BindingLevel::Project,
                Some(1),
                0,
                Activation::Always
            ),
            (
                "rust-style".to_owned(),
                BindingLevel::Project,
                Some(2),
                1,
                Activation::Always
            ),
        ],
        "the project's two attachments, `rust-style` unpinned at its latest"
    );
    assert!(
        !spec.notes.iter().any(|note| note.starts_with("skills:")),
        "{:?}",
        spec.notes
    );
}

/// MOD-9 D75/D78 end to end: a global `always` attachment and an `off` one on `implement`,
/// both written through `set_skill_binding`. `implement`'s step records the skill `off` and
/// renders nothing of it; `prd`, which has no phase-level row, records it `always` and active.
#[tokio::test]
async fn a_phase_off_attachment_turns_a_global_skill_off_for_that_phase_only() {
    use htui_core::model::{
        Activation, Attachment, BindingChange, BindingKey, ChoiceReason, NewSkill, SkillId,
    };
    use htui_core::store::CasOutcome;

    let harness = Harness::new().await;
    let (row, snapshot, prd) = skills_prologue(&harness).await;
    let store = &harness.orch.store;
    let (skill, _) = store
        .create_skill(NewSkill {
            id: SkillId::new(),
            name: "docs-style".to_owned(),
            description: String::new(),
            body: "Write in the active voice.".to_owned(),
            source: serde_json::json!({}),
            created_by: ids::USER,
        })
        .await
        .expect("a new skill");
    let attach = |activation| {
        BindingChange::Attach(Attachment {
            pinned_version: None,
            position: 0,
            activation,
            globs: Vec::new(),
            languages: Vec::new(),
        })
    };
    let global = store
        .set_skill_binding(
            BindingKey::global(skill.id),
            None,
            attach(Activation::Always),
        )
        .await
        .expect("the global attach is legal");
    assert!(matches!(global, CasOutcome::Applied(Some(_))), "{global:?}");
    let off = store
        .set_skill_binding(
            BindingKey::phase(skill.id, ids::PROJECT_HTUI, ids::PHASE_HTUI_IMPLEMENT),
            None,
            attach(Activation::Off),
        )
        .await
        .expect("the phase attach is legal");
    assert!(matches!(off, CasOutcome::Applied(Some(_))), "{off:?}");

    let docs = |choices: &[htui_core::model::SkillChoice]| {
        choice_rows(choices)
            .into_iter()
            .find(|(name, ..)| name == "docs-style")
            .expect("`docs-style` is a recorded candidate")
    };

    let (_, implement) = implement_prompt(&harness, &row, &snapshot, &prd).await;
    assert_eq!(
        docs(&implement.trim.skill_choices),
        ("docs-style".to_owned(), Some(1), false, ChoiceReason::Off),
        "the phase's `off` wins over the global `always`"
    );
    assert!(
        !implement.text.contains("<skill name=\"docs-style\""),
        "an `off` skill does not render: {}",
        implement.text
    );

    harness_engine!(harness.orch, engine);
    assert_eq!(snapshot.phases[0].name, "prd");
    let spec = engine
        .phase_spec(
            &row,
            &snapshot,
            &prd,
            &snapshot.phases[0],
            ids::HTUI_FEAT_3,
            true,
            false,
        )
        .await
        .expect("the spec is built")
        .expect("`prd` requires nothing");
    let other = htui_core::prompt::assemble(&spec, &htui_core::scrub::MinimalScrubber::new([]))
        .expect("the demo `prd` assembles");
    assert_eq!(
        docs(&other.trim.skill_choices),
        ("docs-style".to_owned(), Some(1), true, ChoiceReason::Always),
        "another phase takes the global `always`"
    );
    assert!(
        other
            .text
            .contains("<skill name=\"docs-style\" version=\"1\">"),
        "and renders it: {}",
        other.text
    );
}

/// Create a skill named `name` and attach it `always` at `key` (MOD-127 M1 T3).
async fn attach_always(
    harness: &Harness,
    name: &str,
    key: impl FnOnce(htui_core::model::SkillId) -> htui_core::model::BindingKey,
) {
    use htui_core::model::{Activation, Attachment, BindingChange, NewSkill, SkillId};
    use htui_core::store::CasOutcome;

    let store = &harness.orch.store;
    let (skill, _) = store
        .create_skill(NewSkill {
            id: SkillId::new(),
            name: name.to_owned(),
            description: String::new(),
            body: format!("{name} body."),
            source: serde_json::json!({}),
            created_by: ids::USER,
        })
        .await
        .expect("a new skill");
    let outcome = store
        .set_skill_binding(
            key(skill.id),
            None,
            BindingChange::Attach(Attachment {
                pinned_version: None,
                position: 0,
                activation: Activation::Always,
                globs: Vec::new(),
                languages: Vec::new(),
            }),
        )
        .await
        .expect("the attach is legal");
    assert!(
        matches!(outcome, CasOutcome::Applied(Some(_))),
        "{outcome:?}"
    );
}

/// The `(name, level)` of `item`'s `implement` candidates for `run`, through `phase_spec`.
async fn implement_skill_levels(
    harness: &Harness,
    run: &htui_core::model::Run,
    snapshot: &GraphSnapshot,
    prd: &htui_core::model::RunStep,
    item: htui_core::model::ItemId,
) -> Vec<(String, htui_core::model::BindingLevel)> {
    harness_engine!(harness.orch, engine);
    let implement = snapshot
        .phases
        .iter()
        .find(|phase| phase.name == "implement")
        .expect("the feature graph has an implement phase");
    let spec = engine
        .phase_spec(run, snapshot, prd, implement, item, false, false)
        .await
        .expect("the spec is built")
        .expect("not strict: no input is refused");
    spec.skills
        .iter()
        .map(|skill| (skill.name.clone(), skill.level))
        .collect()
}

/// MOD-127 D5: a workspace attachment reaches a run that holds a workspace, at the workspace
/// level, and the judge of that run's phase reads the same candidates.
#[tokio::test]
async fn a_workspace_attachment_reaches_a_run_with_a_workspace() {
    use htui_core::model::BindingKey;
    use htui_core::model::BindingLevel;

    let harness = Harness::new().await;
    let (mut row, snapshot, prd) = skills_prologue(&harness).await;
    attach_always(&harness, "ws-style", |skill| {
        BindingKey::workspace(skill, ids::WORKSPACE_PLATFORM)
    })
    .await;
    row.workspace_id = Some(ids::WORKSPACE_PLATFORM);
    let item = row.item_id.expect("an item's run");

    let levels = implement_skill_levels(&harness, &row, &snapshot, &prd, item).await;
    assert!(
        levels.contains(&("ws-style".to_owned(), BindingLevel::Workspace)),
        "{levels:?}"
    );

    harness_engine!(harness.orch, engine);
    let implement = snapshot
        .phases
        .iter()
        .find(|phase| phase.name == "implement")
        .expect("the feature graph has an implement phase");
    let judge = engine
        .judge_prompts(&row, &snapshot, implement, 1, &[&prd])
        .await
        .expect("the judge's inputs are read")
        .expect("the judge assembles");
    assert!(
        judge
            .forward
            .trim
            .skill_choices
            .iter()
            .any(|choice| choice.name == "ws-style"),
        "the judge resolves the workspace level too: {:?}",
        judge.forward.trim.skill_choices
    );

    // Another workspace's attachment does not reach it.
    attach_always(&harness, "other-ws-style", |skill| {
        BindingKey::workspace(skill, ids::WORKSPACE_GRAPHICS)
    })
    .await;
    let levels = implement_skill_levels(&harness, &row, &snapshot, &prd, item).await;
    assert!(
        !levels.iter().any(|(name, _)| name == "other-ws-style"),
        "{levels:?}"
    );
}

/// MOD-127 D5: a run with no workspace (a chat run, or a project in none or several) gets no
/// workspace-level candidate.
#[tokio::test]
async fn a_chat_run_without_a_workspace_gets_no_workspace_attachment() {
    use htui_core::model::BindingKey;

    let harness = Harness::new().await;
    let (mut row, snapshot, prd) = skills_prologue(&harness).await;
    attach_always(&harness, "ws-style", |skill| {
        BindingKey::workspace(skill, ids::WORKSPACE_PLATFORM)
    })
    .await;
    row.workspace_id = None;
    let item = row.item_id.expect("an item's run");

    let levels = implement_skill_levels(&harness, &row, &snapshot, &prd, item).await;
    assert!(
        !levels.iter().any(|(name, _)| name == "ws-style"),
        "{levels:?}"
    );
}

/// MOD-127 D5: an item-kind attachment reaches the items of that kind and no others.
#[tokio::test]
async fn an_item_kind_attachment_reaches_only_items_of_that_kind() {
    use htui_core::model::{BindingKey, BindingLevel};

    let harness = Harness::new().await;
    let (row, snapshot, prd) = skills_prologue(&harness).await;
    attach_always(&harness, "feat-style", |skill| {
        BindingKey::item_kind(skill, ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT)
    })
    .await;
    let feat = row.item_id.expect("an item's run");
    assert_eq!(feat, ids::HTUI_FEAT_3);

    let levels = implement_skill_levels(&harness, &row, &snapshot, &prd, feat).await;
    assert!(
        levels.contains(&("feat-style".to_owned(), BindingLevel::ItemKind)),
        "{levels:?}"
    );

    let levels = implement_skill_levels(&harness, &row, &snapshot, &prd, ids::HTUI_FIX_1).await;
    assert!(
        !levels.iter().any(|(name, _)| name == "feat-style"),
        "a `fix` item is not a `feat` item: {levels:?}"
    );
}

/// Plan R-15: a phase renamed after the snapshot is not found by `(graph id, name)`, so its
/// phase-level attachments cannot be applied — and the record says so, rather than losing them
/// silently.
#[tokio::test]
async fn a_renamed_phase_falls_back_to_project_skills_with_a_note() {
    use htui_core::model::BindingLevel;
    use htui_core::store::CasOutcome;

    let harness = Harness::new().await;
    let (row, snapshot, prd) = skills_prologue(&harness).await;
    let live = harness
        .orch
        .store
        .phases(snapshot.graph.id)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|phase| phase.id == ids::PHASE_HTUI_IMPLEMENT)
        .expect("the snapshot's graph is the live `feature` graph");
    let renamed = harness
        .orch
        .store
        .update_phase(
            ids::PHASE_HTUI_IMPLEMENT,
            live.updated_at,
            PhasePatch {
                name: Some("build".to_owned()),
                ..PhasePatch::default()
            },
        )
        .await
        .expect("the rename is legal");
    assert!(matches!(renamed, CasOutcome::Applied(_)), "{renamed:?}");

    let (spec, _) = implement_prompt(&harness, &row, &snapshot, &prd).await;
    let rust_style = spec
        .skills
        .iter()
        .find(|skill| skill.name == "rust-style")
        .expect("the project still attaches `rust-style`");
    assert_eq!(
        (rust_style.level, rust_style.version),
        (BindingLevel::Project, Some(2)),
        "the project's attachment, since the phase's cannot be found"
    );
    let expected = format!(
        "skills: phase `implement` is no longer in graph `{}`; phase-level attachments were \
             not applied",
        snapshot.graph.name
    );
    assert!(
        spec.notes.contains(&expected),
        "{expected:?} in {:?}",
        spec.notes
    );
}

/// MOD-9 D48 with D49 withdrawn (blueprint amendment): a judge body that places `{{skills}}`
/// renders the **judged** phase's skills, the same block in both orders, recorded `always`.
/// The project appends such a body as `judge` v2, which the judge reads as the latest.
#[tokio::test]
async fn a_judge_renders_the_judged_phases_skills_in_both_orders() {
    use htui_core::model::{ChoiceReason, NewPromptTemplate, PromptTemplateId};
    use htui_core::store::CasOutcome;

    let harness = Harness::new().await;
    let default = htui_core::prompt::body_of("judge").expect("`judge` has a default body");
    assert!(
        !default.contains("{{skills}}"),
        "D49 is withdrawn: the default judge body places no `{{{{skills}}}}`"
    );
    let body = default.replacen("{{task}}\n", "{{task}}\n{{skills}}\n", 1);
    assert_ne!(
        body, default,
        "the default places `{{{{task}}}}` on its own line"
    );
    let appended = harness
        .orch
        .store
        .append_prompt_template(
            NewPromptTemplate {
                id: PromptTemplateId::new(),
                project_id: ids::PROJECT_HTUI,
                name: "judge".to_owned(),
                body,
                created_by: harness.orch.user(),
            },
            Some(1),
        )
        .await
        .expect("a judge body may place `{{skills}}` (D48)");
    assert!(matches!(appended, CasOutcome::Applied(_)), "{appended:?}");

    let (row, snapshot, prd) = skills_prologue(&harness).await;
    let implement = snapshot
        .phases
        .iter()
        .find(|phase| phase.name == "implement")
        .expect("the feature graph has an implement phase");
    assert_eq!(
        implement.judge, None,
        "the demo project names no judge agent, so nothing is pinned and the judge reads the \
             latest `judge` body (plan D53)"
    );
    let (_, phase) = implement_prompt(&harness, &row, &snapshot, &prd).await;
    let phase_block = *skills_sections(&phase.text)
        .first()
        .expect("the phase step renders a skills section");

    harness_engine!(harness.orch, engine);
    let JudgePrompts {
        forward,
        reversed,
        template,
    } = engine
        .judge_prompts(&row, &snapshot, implement, 1, &[&prd])
        .await
        .expect("the judge's inputs are read")
        .expect("the judge assembles");
    assert_eq!(
        (template.name.as_str(), template.version),
        ("judge", 2),
        "the body that places `{{{{skills}}}}`"
    );
    assert!(
        skills_sections(&forward.text).contains(&phase_block),
        "the judge renders the judged phase's skills block verbatim: {}",
        forward.text
    );
    assert_eq!(
        skills_sections(&forward.text),
        skills_sections(&reversed.text),
        "the same skills in both orders"
    );
    assert_eq!(
        choice_rows(&forward.trim.skill_choices),
        vec![
            ("tests".to_owned(), Some(1), true, ChoiceReason::Always),
            ("rust-style".to_owned(), Some(1), true, ChoiceReason::Always),
        ]
    );
    assert_eq!(forward.trim.skill_choices, reversed.trim.skill_choices);
}

/// MOD-9 D40 with D49 withdrawn: the default judge body places no `{{skills}}`, so the judged
/// phase's candidates are resolved and recorded `not_placed`, and the judge renders no skills
/// section of its own (the replayed task keeps the candidate's).
#[tokio::test]
async fn the_default_judge_records_the_judged_phases_skills_not_placed() {
    use htui_core::model::ChoiceReason;

    let harness = Harness::new().await;
    let (row, snapshot, prd) = skills_prologue(&harness).await;
    let implement = snapshot
        .phases
        .iter()
        .find(|phase| phase.name == "implement")
        .expect("the feature graph has an implement phase");
    let (_, phase) = implement_prompt(&harness, &row, &snapshot, &prd).await;
    let phase_block = *skills_sections(&phase.text)
        .first()
        .expect("the phase step renders a skills section");

    harness_engine!(harness.orch, engine);
    let JudgePrompts {
        forward,
        reversed,
        template,
    } = engine
        .judge_prompts(&row, &snapshot, implement, 1, &[&prd])
        .await
        .expect("the judge's inputs are read")
        .expect("the judge assembles");
    assert_eq!(
        (template.name.as_str(), template.version),
        ("judge", 1),
        "the seeded default body"
    );
    for prompt in [&forward, &reversed] {
        assert!(
            !skills_sections(&prompt.text).contains(&phase_block),
            "the default judge renders no skills section of its own: {}",
            prompt.text
        );
        assert!(
            prompt
                .trim
                .sections
                .iter()
                .all(|section| section.name != htui_core::prompt::SectionName::Skills),
            "{:?}",
            prompt.trim.sections
        );
        assert_eq!(
            choice_rows(&prompt.trim.skill_choices),
            vec![
                ("tests".to_owned(), Some(1), false, ChoiceReason::NotPlaced),
                (
                    "rust-style".to_owned(),
                    Some(1),
                    false,
                    ChoiceReason::NotPlaced
                ),
            ],
            "every candidate is recorded, none placed"
        );
    }
}
