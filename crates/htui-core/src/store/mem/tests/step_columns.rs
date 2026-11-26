//! Step usage and prompt columns, bound-skill reads, global attachments and the upstream walk.

use super::*;

/// The columns `store::conformance` cannot see, because §6.1 returns neither `run_step.usage`
/// nor `run_step.prompt_digest` (plan D15(a)). Read straight out of `State`, which is what a
/// unit test in this module is for; `pg_criteria.rs` asserts the same rule in SQL.
#[tokio::test]
async fn set_step_usage_writes_usage_every_time_and_the_digest_only_when_supplied() {
    let store = MemStore::demo();
    store
        .set_step_usage(
            StepFence::Unleased,
            ids::STEP_IMPL,
            json!({ "input_tokens": 7 }),
            Some("abc".to_owned()),
        )
        .await
        .expect("the first write lands");
    store
        .set_step_usage(
            StepFence::Unleased,
            ids::STEP_IMPL,
            json!({ "input_tokens": 9 }),
            None,
        )
        .await
        .expect("the second write lands");

    let step = store.read(|state| {
        state
            .steps
            .get(&ids::STEP_IMPL)
            .cloned()
            .expect("the fixture step")
    });
    assert_eq!(
        step.usage,
        Some(json!({ "input_tokens": 9 })),
        "usage is overwritten by every call"
    );
    assert_eq!(
        step.prompt_digest.as_deref(),
        Some("abc"),
        "a `None` digest leaves the stored one alone (plan D15(b))"
    );
}

/// `set_step_prompt` writes `prompt_digest` and `trim_record` and **nothing else**
/// (`docs/ANA-5.md` §4.4).
///
/// The conformance case can only see the two `RunStepSummary` fields, because §6.1 returns
/// neither column; this reads `State` directly, which is what a unit test in this module is
/// for. `usage` is the column that proves "nothing else": the fixture leaves it `None`, a
/// `set_step_usage` call fills it, and a later `set_step_prompt` must not disturb it — the two
/// writers of `prompt_digest` share the column and must not share anything more.
#[tokio::test]
async fn set_step_prompt_writes_both_columns() {
    let store = MemStore::demo();
    store
        .set_step_usage(
            StepFence::Unleased,
            ids::STEP_IMPL,
            json!({ "input_tokens": 7 }),
            None,
        )
        .await
        .expect("the usage write lands");
    store
        .set_step_prompt(
            StepFence::Unleased,
            ids::STEP_IMPL,
            "9f8e",
            &json!({ "estimated_after": 34_000, "sections": [], "v": 1 }),
        )
        .await
        .expect("the prompt write lands");

    let step = store.read(|state| {
        state
            .steps
            .get(&ids::STEP_IMPL)
            .cloned()
            .expect("the fixture step")
    });
    assert_eq!(
        step.prompt_digest.as_deref(),
        Some("9f8e"),
        "the digest is written unconditionally, unlike `set_step_usage`'s optional one"
    );
    assert_eq!(
        step.trim_record,
        Some(json!({ "estimated_after": 34_000, "sections": [], "v": 1 })),
        "the record is stored whole, not a projection of it"
    );
    assert_eq!(
        step.usage,
        Some(json!({ "input_tokens": 7 })),
        "the pre-flight audit does not touch the post-flight figure"
    );

    let unknown = store
        .set_step_prompt(StepFence::Unleased, StepId::new(), "9f8e", &json!({}))
        .await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "an unknown step is NotFound, got {unknown:?}"
    );
}

/// The read the preview makes for its skills section: `R-SKL-2`'s collapse over the fixture's
/// two project bindings and one phase override (`docs/ANA-5.md` §4.2).
///
/// The fixture is built so that three mistakes are each caught by a different assertion.
/// Rendering `rust-style` twice — the bug OpenHands had to fix — shows up in the length.
/// Ignoring the phase's `pinned_version` shows up as v2 where v1 is in force. And keeping the
/// project order rather than the collapsed `(position, name bytes)` one shows up as
/// `rust-style` before `tests`, because the phase binding sits at position 2 and `tests` at 0.
#[tokio::test]
async fn a_preview_style_bound_skills_read_collapses_overrides() {
    let store = MemStore::demo();

    let project_level = store
        .bound_skills(ResolveScope::project(ids::PROJECT_HTUI, None))
        .await
        .expect("bound_skills must not fail");
    assert_eq!(
        project_level
            .iter()
            .map(|skill| (skill.name.as_str(), skill.version, skill.position))
            .collect::<Vec<_>>(),
        vec![("tests", Some(1), 0), ("rust-style", Some(2), 1)],
        "with no phase, the project bindings alone, each at its latest version"
    );

    let with_phase = store
        .bound_skills(ResolveScope::project(
            ids::PROJECT_HTUI,
            Some(ids::PHASE_HTUI_IMPLEMENT),
        ))
        .await
        .expect("bound_skills must not fail");
    assert_eq!(
        with_phase
            .iter()
            .map(|skill| (skill.name.as_str(), skill.version, skill.position))
            .collect::<Vec<_>>(),
        vec![("tests", Some(1), 0), ("rust-style", Some(1), 2)],
        "the phase binding overrides the project one: once, pinned to v1, at position 2"
    );
    assert_eq!(
        with_phase[1].body, "Prefer `expect` with a reason.",
        "the pinned version's body, not the latest one's"
    );

    assert!(
        store
            .bound_skills(ResolveScope::project(ids::PROJECT_AGY, None))
            .await
            .expect("bound_skills must not fail")
            .is_empty(),
        "a project with no bindings has no skills, not every skill"
    );
}

/// The demo data plus one global attachment (ANA-22 §6 item 2): skill `house`, v1 body
/// `"House rules."`, attached with `project_id` and `phase_id` both `None`, at position 5.
fn demo_with_a_global_skill() -> (MemStore, crate::model::SkillId) {
    let mut data = crate::fixtures::demo_data();
    let house = crate::model::SkillId::new();
    let now = Utc::now();
    data.skills.push(crate::model::Skill {
        id: house,
        name: "house".to_owned(),
        description: "House rules for every project.".to_owned(),
        created_by: ids::USER,
        created_at: now,
        updated_at: now,
    });
    data.skill_versions.push(crate::model::SkillVersion {
        skill_id: house,
        version: 1,
        body: "House rules.".to_owned(),
        source: json!({}),
        created_by: ids::USER,
        created_at: now,
    });
    data.skill_bindings.push(crate::model::Binding {
        id: crate::model::SkillBindingId::new(),
        target: crate::model::BindingRef::Skill(house),
        workspace_id: None,
        project_id: None,
        item_kind_id: None,
        phase_id: None,
        pinned_version: None,
        position: 5,
        activation: crate::model::Activation::Always,
        globs: Vec::new(),
        languages: Vec::new(),
        updated_at: now,
    });
    (MemStore::from_demo(data), house)
}

/// ANA-22 §6 item 2: a global attachment is a candidate of every project's steps, and sorts
/// with the project's and the phase's by `(position, name bytes)`.
#[tokio::test]
async fn a_global_attachment_reaches_every_project() {
    use crate::model::BindingLevel;
    let (store, house) = demo_with_a_global_skill();

    let agy = store
        .bound_skills(ResolveScope::project(ids::PROJECT_AGY, None))
        .await
        .expect("bound_skills must not fail");
    assert_eq!(
        agy.iter()
            .map(|s| (s.skill_id, s.level, s.version, s.position))
            .collect::<Vec<_>>(),
        vec![(house, BindingLevel::Global, Some(1), 5)],
        "a project with no attachment of its own still gets the global one"
    );
    assert_eq!(agy[0].body, "House rules.");

    let implement = store
        .bound_skills(ResolveScope::project(
            ids::PROJECT_HTUI,
            Some(ids::PHASE_HTUI_IMPLEMENT),
        ))
        .await
        .expect("bound_skills must not fail");
    assert_eq!(
        implement
            .iter()
            .map(|s| (s.name.as_str(), s.level, s.version, s.position))
            .collect::<Vec<_>>(),
        vec![
            ("tests", BindingLevel::Project, Some(1), 0),
            ("rust-style", BindingLevel::Phase, Some(1), 2),
            ("house", BindingLevel::Global, Some(1), 5),
        ],
        "the global attachment joins the project's and the phase's, in (position, name) order"
    );
}

/// ANA-22 §7.1: `project_id` keeps `ON DELETE CASCADE`, which never fires for a NULL key, so
/// a global attachment survives a project delete and the reach counts the project's own rows.
#[tokio::test]
async fn delete_project_keeps_global_attachments() {
    let (store, house) = demo_with_a_global_skill();

    let reach = store
        .delete_project(ids::PROJECT_HTUI)
        .await
        .expect("the delete lands");
    assert_eq!(
        reach.skill_bindings, 3,
        "the reach counts the project's own three attachments, not the global one"
    );
    assert_eq!(
        store
            .bound_skills(ResolveScope::project(ids::PROJECT_AGY, None))
            .await
            .expect("bound_skills must not fail")
            .iter()
            .map(|s| s.skill_id)
            .collect::<Vec<_>>(),
        vec![house],
        "the global attachment is still every remaining project's"
    );
}

/// The four rules of the amended §7.3 walk that a reader would get wrong by analogy with
/// [`ReadStore::links`], asserted against the same fixture from the same root.
///
/// The conformance case pins the walk's output; this one pins it against `links`, because the
/// two traversals sit twenty lines apart in this file and the failure mode is copying the
/// wrong one. `links(AGY_FIX_1, 2)` is undirected, un-kind-filtered and unscoped, so it
/// reaches strictly more items — and every extra item it reaches is a rule this walk keeps.
#[tokio::test]
async fn upstream_walk_is_directed_and_kind_filtered() {
    let store = MemStore::demo();
    let scope = crate::model::PromptScope::from_scope(
        &Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
        },
        ids::PROJECT_AGY,
    );

    let upstream = store
        .upstream_summaries(ids::AGY_FIX_1, 2, &scope)
        .await
        .expect("the walk must not fail");
    let walked: Vec<ItemId> = upstream.iter().map(|entry| entry.item_id).collect();

    /// Every item [`ReadStore::links`] reaches, root included: the undirected comparison.
    async fn neighbourhood(store: &MemStore, root: ItemId, hops: u8) -> Vec<ItemId> {
        let graph = store
            .links(root, hops)
            .await
            .expect("the neighbourhood must not fail");
        graph.nodes.iter().map(|node| node.item_id).collect()
    }

    let around_fix_1 = neighbourhood(&store, ids::AGY_FIX_1, 2).await;
    for reached in &walked {
        assert!(
            around_fix_1.contains(reached),
            "the directed walk cannot reach what the undirected one does not"
        );
    }
    assert!(
        !walked.contains(&ids::AGY_FIX_1),
        "the root is the step's own item and is never an upstream entry"
    );
    assert_eq!(
        walked.iter().filter(|id| **id == ids::HTUI_ANA_1).count(),
        1,
        "the diamond's apex is reached twice at depth 2 and rendered once"
    );

    // Directed. `htui:ANA-1` has four live edges and every one of them points *at* it, so the
    // undirected `links` finds four neighbours and the upstream walk finds nothing at all.
    let htui = crate::model::PromptScope::from_scope(
        &Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
        },
        ids::PROJECT_HTUI,
    );
    assert_eq!(
        neighbourhood(&store, ids::HTUI_ANA_1, 1).await.len(),
        5,
        "root + 4"
    );
    assert!(
        store
            .upstream_summaries(ids::HTUI_ANA_1, 1, &htui)
            .await
            .expect("the walk must not fail")
            .is_empty(),
        "every edge at ANA-1 is incoming, and `to_item_id` is the only one followed"
    );

    // Kind-filtered. `FEAT-3` has one `origin` edge and one `relates` edge, both outgoing.
    let feat_3: Vec<ItemId> = store
        .upstream_summaries(ids::HTUI_FEAT_3, 1, &htui)
        .await
        .expect("the walk must not fail")
        .iter()
        .map(|entry| entry.item_id)
        .collect();
    assert_eq!(
        feat_3,
        vec![ids::HTUI_ANA_1],
        "`relates` is context, not upstream: only the `origin` target is followed"
    );
    assert!(
        neighbourhood(&store, ids::HTUI_FEAT_3, 1)
            .await
            .contains(&ids::HTUI_FEAT_1),
        "…while `links` follows the same `relates` edge, which is what it is for"
    );
}
