//! Tests of `traits`.
#![cfg(test)]

use super::{
    LIVE_RUN_STATUSES, checklist_turn_needs_a_graph_run, coordinator_turn_interrupted,
    not_startable, project_slug_is_reserved, project_slug_refusal, run_workspace_for,
    scope_row_is_deleted_with_its_workspace, startable, workspace_gone, workspace_has_live_run,
    workspace_has_stopped_run,
};
use crate::model::{ItemState, RunStatus, Status, WorkspaceId};
use crate::store::StoreError;

/// MOD-136 M3 S2: the two sentences a turn's store writes and refuses with, word for word.
#[test]
fn the_coordinator_turn_sentences_are_pinned() {
    assert_eq!(
        checklist_turn_needs_a_graph_run(),
        "a checklist turn is opened for a graph run of the coordinator's project"
    );
    assert_eq!(
        coordinator_turn_interrupted(),
        "interrupted: the process hosting this coordinator turn stopped"
    );
}

/// MOD-136 M4 S2: the five sentences a relay is refused with, word for word.
#[test]
fn the_relay_sentences_are_pinned() {
    use super::{
        relay_is_one_hop, relay_needs_a_workspace_turn, relay_target_not_below,
        relayed_turn_is_not_a_checklist, relayed_turn_needs_a_lease,
    };
    assert_eq!(
        relay_needs_a_workspace_turn(),
        "a relay is opened by a workspace coordinator's live turn"
    );
    assert_eq!(relay_is_one_hop(), "a relayed turn is not relayed again");
    assert_eq!(
        relay_target_not_below("vulkan-tutorials", "@platform"),
        "`vulkan-tutorials` is not a project of the `@platform` coordinator's workspace"
    );
    assert_eq!(
        relayed_turn_is_not_a_checklist(),
        "a relayed turn is not a checklist turn"
    );
    assert_eq!(
        relayed_turn_needs_a_lease(),
        "a relayed turn is started under its host's lease"
    );
}

/// MOD-147 D8: a scope row's runs carry its workspace (`None` filled, another refused); a
/// user project keeps whatever was asked.
#[test]
fn run_workspace_for_fills_keeps_and_refuses() {
    let (a, w, x) = (WorkspaceId::new(), WorkspaceId::new(), WorkspaceId::new());
    assert_eq!(run_workspace_for(None, None), Ok(None));
    assert_eq!(run_workspace_for(None, Some(a)), Ok(Some(a)));
    assert_eq!(run_workspace_for(Some(w), None), Ok(Some(w)));
    assert_eq!(run_workspace_for(Some(w), Some(w)), Ok(Some(w)));
    assert_eq!(run_workspace_for(Some(w), Some(x)), Err(x));
}

/// MOD-144 Δ8: only an `open` item with no live graph run may start; every refusal names the
/// item and its derived state by its word, never a stored `item.status`.
#[test]
fn startable_admits_only_an_open_item_with_no_live_run() {
    assert!(startable("HTUI-1", Status::Open, None).is_ok());
    assert_eq!(
        LIVE_RUN_STATUSES.to_vec(),
        RunStatus::ALL
            .iter()
            .copied()
            .filter(|status| status.is_active())
            .collect::<Vec<_>>(),
        "the live set is `is_active`"
    );
    let refusal = |status: Status, live: Option<RunStatus>| match startable("HTUI-1", status, live)
    {
        Err(StoreError::Constraint(sentence)) => sentence,
        other => {
            panic!("({status}, {live:?}) must be refused as Constraint, got {other:?}")
        }
    };
    for live in LIVE_RUN_STATUSES {
        assert_eq!(
            refusal(Status::Open, Some(live)),
            not_startable("HTUI-1", ItemState::of(Status::Open, Some(live)))
        );
    }
    assert_eq!(
        refusal(Status::Open, Some(RunStatus::Running)),
        "item HTUI-1 is `running`: a live run holds it"
    );
    assert_eq!(
        refusal(Status::Open, Some(RunStatus::AwaitingApproval)),
        "item HTUI-1 is `needs you`: a live run holds it"
    );
    for live in core::iter::once(None).chain(LIVE_RUN_STATUSES.map(Some)) {
        assert_eq!(
            refusal(Status::Blocked, live),
            "item HTUI-1 is `blocked`: unblock it first"
        );
        assert_eq!(refusal(Status::Closed, live), "item HTUI-1 is `closed`");
    }
}

/// MOD-147 A1: the refusal counts the live runs, `1 live run` / `2 live runs`, and never
/// says "stop": a `stopped` run is live too (R1 M2), so stopping it cannot clear the refusal.
#[test]
fn workspace_has_live_run_counts_runs() {
    assert_eq!(
        workspace_has_live_run("shop", 1),
        "workspace `shop` has 1 live run; finish or cancel it before deleting the workspace"
    );
    assert_eq!(
        workspace_has_live_run("shop", 3),
        "workspace `shop` has 3 live runs; finish or cancel them before deleting the \
             workspace"
    );
}

/// MOD-125 M2 D10: the gone-workspace refusal names what to do.
#[test]
fn workspace_gone_says_switch_workspace() {
    assert_eq!(
        workspace_gone(),
        "this workspace no longer exists: switch workspace"
    );
}

/// MOD-125 M2 D9: the stopped-run refusal counts its runs; M3 F2: it names the direct
/// cancel first, then the resume.
#[test]
fn workspace_has_stopped_run_counts_runs() {
    assert_eq!(
        workspace_has_stopped_run("shop", 1),
        "workspace `shop` has 1 stopped run; cancel it, or resume the workspace and let it \
             finish, before deleting the workspace"
    );
    assert_eq!(
        workspace_has_stopped_run("shop", 2),
        "workspace `shop` has 2 stopped runs; cancel them, or resume the workspace and let \
             them finish, before deleting the workspace"
    );
}

/// MOD-147 D3 / A2: the reserved-slug judge refuses only the scope-row form, and the
/// scope-row delete names both rows.
#[test]
fn scope_row_sentences_name_the_rows() {
    assert_eq!(project_slug_refusal("ops"), None);
    assert_eq!(
        project_slug_refusal("@ops"),
        Some(project_slug_is_reserved("@ops"))
    );
    assert_eq!(
        project_slug_is_reserved("@ops"),
        "project.slug `@ops` starts with `@`, which is reserved for a workspace's scope row"
    );
    assert_eq!(
        scope_row_is_deleted_with_its_workspace("@shop"),
        "project `@shop` is workspace `shop`'s own scope row; delete the workspace instead"
    );
}

// ---- MOD-139 M1: divided fan-out's records (plan D1, D4, D6) ----

/// MOD-139 D6: a reserved template name is refused before the planner suffix, and a plain name
/// (`plan` included) passes.
#[test]
fn phase_name_refusal_names_the_template_role_first() {
    assert_eq!(
        super::phase_name_refusal("judge"),
        Some(super::reserved_phase_name("judge"))
    );
    assert_eq!(
        super::phase_name_refusal("implement:plan"),
        Some(super::plan_suffix_phase_name("implement:plan"))
    );
    assert_eq!(
        super::plan_suffix_phase_name("implement:plan"),
        "`implement:plan` ends in `:plan`, which names a divided phase's planner, not a phase"
    );
    assert_eq!(super::phase_name_refusal("implement"), None);
    assert_eq!(super::phase_name_refusal("plan"), None);
}

/// MOD-139 D4 (blueprint P-7): `insert_run_plan`'s shape rules, judged before any read.
#[test]
fn run_plan_refusal_refuses_negatives_and_nul() {
    use crate::model::{NewRunPlan, PlanScope, RunId, RunPlanId, StepId};
    use serde_json::json;
    let clean = NewRunPlan {
        id: RunPlanId::new(),
        run_id: RunId::new(),
        revision: 0,
        planner_step_id: StepId::new(),
        scope: PlanScope::Parts,
        base_position: 3,
        body: json!({"parts": [{"key": "api"}]}),
        digest: "sha256:abc".to_owned(),
    };
    assert_eq!(super::run_plan_refusal(&clean), None);
    let refused = |plan: NewRunPlan| super::run_plan_refusal(&plan);
    assert_eq!(
        refused(NewRunPlan {
            revision: -1,
            ..clean.clone()
        }),
        Some("run_plan.revision must be 0 or more, not -1".to_owned())
    );
    assert_eq!(
        refused(NewRunPlan {
            base_position: -1,
            ..clean.clone()
        }),
        Some("run_plan.base_position must be 0 or more, not -1".to_owned())
    );
    assert_eq!(
        refused(NewRunPlan {
            digest: "sha\u{0}".to_owned(),
            ..clean.clone()
        }),
        Some(super::has_nul("run_plan.digest"))
    );
    assert_eq!(
        refused(NewRunPlan {
            body: json!({"a": ["x\u{0}"]}),
            ..clean.clone()
        }),
        Some(super::has_nul("run_plan.body"))
    );
    assert_eq!(
        refused(NewRunPlan {
            body: json!({"k\u{0}": 1}),
            ..clean.clone()
        }),
        Some(super::has_nul("run_plan.body"))
    );
    assert_eq!(
        super::planner_not_in_run(clean.planner_step_id, clean.run_id),
        format!(
            "planner step {} is not a step of run {}",
            clean.planner_step_id, clean.run_id
        )
    );
    assert_eq!(
        super::plan_revision_taken(clean.run_id, 2),
        format!("run {} already has plan revision 2", clean.run_id)
    );
}

/// MOD-139 D1, D4 (blueprint P-7): the part and stage CHECKs of `0029_divided_fanout.sql`,
/// worded once for both stores.
#[test]
fn run_step_refusal_mirrors_the_0028_checks() {
    use crate::model::{NewRunStep, RunId, StepId, StepRole};
    let row =
        |role: StepRole, position: i32, parent: Option<StepId>, key: Option<&str>| NewRunStep {
            id: StepId::new(),
            run_id: RunId::new(),
            position,
            attempt: 1,
            fanout_index: 0,
            phase_name: "implement".to_owned(),
            agent_id: None,
            model: None,
            role,
            parent_step_id: parent,
            node_key: key.map(str::to_owned),
        };
    let refused = |new: NewRunStep| super::run_step_refusal(&new);
    let parent = Some(StepId::new());

    // Accepted: the shapes §T1.2 probe 3 wrote, and an ordinary step.
    assert_eq!(refused(row(StepRole::Step, 0, None, None)), None);
    assert_eq!(refused(row(StepRole::Planner, 1, None, None)), None);
    assert_eq!(
        refused(row(StepRole::Part, 5, parent, Some("implement/api"))),
        None
    );
    // MOD-164 D3: capture at -4; nothing binds a key to its position, so -4/pick passes too.
    // MOD-166 M2 D1: revalidate at -5, and (as the CHECK) at any other stage position.
    for (position, key) in [
        (-5, "revalidate"),
        (-1, "revalidate"),
        (-5, "capture"),
        (-4, "capture"),
        (-4, "pick"),
        (-3, "pick"),
        (-2, "prepare"),
        (-1, "collect"),
    ] {
        assert_eq!(
            refused(row(StepRole::Stage, position, None, Some(key))),
            None,
            "{key} at {position}"
        );
    }

    // chk_run_step_part.
    let part = "a part step names its parent step and its node key";
    assert_eq!(
        refused(row(StepRole::Part, 5, None, Some("implement/api"))).as_deref(),
        Some(part)
    );
    assert_eq!(
        refused(row(StepRole::Part, 5, parent, None)).as_deref(),
        Some(part)
    );

    // The self-parent CHECK (MOD-139 M1 R1): any other step may be the parent, never the row
    // itself, whatever its role.
    assert_eq!(refused(row(StepRole::Consult, 2, parent, None)), None);
    let own = "a step is not its own parent";
    for (role, key) in [
        (StepRole::Step, None),
        (StepRole::Consult, None),
        (StepRole::Part, Some("implement/api")),
    ] {
        let mut new = row(role, 2, None, key);
        new.parent_step_id = Some(new.id);
        assert_eq!(refused(new).as_deref(), Some(own), "{role}");
    }

    // chk_run_step_stage.
    assert_eq!(
        refused(row(StepRole::Stage, 0, None, Some("pick"))).as_deref(),
        Some("a stage step sits at position -5, -4, -3, -2 or -1, not 0")
    );
    assert_eq!(
        refused(row(StepRole::Stage, -6, None, Some("capture"))).as_deref(),
        Some("a stage step sits at position -5, -4, -3, -2 or -1, not -6")
    );
    assert_eq!(
        refused(row(StepRole::Step, -4, None, None)).as_deref(),
        Some("position -4 is reserved for stage steps, not a step step")
    );
    assert_eq!(
        refused(row(StepRole::Step, -1, None, None)).as_deref(),
        Some("position -1 is reserved for stage steps, not a step step")
    );
    assert_eq!(
        refused(row(StepRole::Planner, -2, None, None)).as_deref(),
        Some("position -2 is reserved for stage steps, not a planner step")
    );
    assert_eq!(
        refused(row(StepRole::Stage, -1, None, Some("nope"))).as_deref(),
        Some(
            "a stage step's node key is revalidate, capture, pick, prepare or collect, not `nope`"
        )
    );
    assert_eq!(
        refused(row(StepRole::Stage, -1, None, None)).as_deref(),
        Some("a stage step's node key is revalidate, capture, pick, prepare or collect, not none")
    );

    // The NUL Postgres `text` cannot hold.
    assert_eq!(
        refused(row(StepRole::Part, 5, parent, Some("a\u{0}b"))),
        Some(super::has_nul("run_step.node_key"))
    );
}

// ---- MOD-139 M2: admission (plan D9) ----

/// An admission of one `New` revision 0 with one clean part at 5, for the shape tests.
fn clean_admission() -> crate::model::PlanAdmission {
    use crate::model::{
        NewRunPlan, NewRunStep, PlanAdmission, PlanScope, PlanToAdmit, RunId, RunPlanId, StepId,
        StepRole,
    };
    use serde_json::json;
    let run_id = RunId::new();
    let planner = StepId::new();
    PlanAdmission {
        run_id,
        planner_step_id: planner,
        plan: PlanToAdmit::New(NewRunPlan {
            id: RunPlanId::new(),
            run_id,
            revision: 0,
            planner_step_id: planner,
            scope: PlanScope::Parts,
            base_position: 5,
            body: json!({"scope": "parts", "parts": []}),
            digest: "sha256:abc".to_owned(),
        }),
        base_refs: json!({"repo": "abc"}),
        parts: vec![NewRunStep {
            id: StepId::new(),
            run_id,
            position: 5,
            attempt: 1,
            fanout_index: 0,
            phase_name: "implement/api".to_owned(),
            agent_id: None,
            model: None,
            role: StepRole::Part,
            parent_step_id: Some(planner),
            node_key: Some("implement/api".to_owned()),
        }],
        at: chrono::DateTime::UNIX_EPOCH,
    }
}

/// MOD-139 M2 D9 (blueprint §1.3): one assertion per shape rule, in its order.
#[test]
fn plan_admission_refusal_judges_the_shape_in_order() {
    use crate::model::{PlanAdmission, PlanToAdmit, RunId, StepId, StepRole};
    use serde_json::json;
    let clean = clean_admission();
    assert_eq!(super::plan_admission_refusal(&clean), None);
    let refused = |admission: PlanAdmission| super::plan_admission_refusal(&admission);
    let with_plan = |edit: &dyn Fn(&mut crate::model::NewRunPlan)| {
        let mut admission = clean.clone();
        let PlanToAdmit::New(plan) = &mut admission.plan else {
            unreachable!("clean_admission admits a New plan")
        };
        edit(plan);
        admission
    };

    // (1) A New plan's own rules come first, even when its run also mismatches.
    assert_eq!(
        refused(with_plan(&|plan| {
            plan.revision = -1;
            plan.run_id = RunId::new();
        })),
        Some("run_plan.revision must be 0 or more, not -1".to_owned())
    );
    // (2) A New plan naming another run, or another planner.
    let PlanToAdmit::New(plan) = &clean.plan else {
        unreachable!("clean_admission admits a New plan")
    };
    assert_eq!(
        refused(with_plan(&|plan| plan.run_id = RunId::new())),
        Some(super::admission_plan_mismatch(plan.id))
    );
    assert_eq!(
        refused(with_plan(&|plan| plan.planner_step_id = StepId::new())),
        Some(super::admission_plan_mismatch(plan.id))
    );
    // (3) No part, even with a bad `base_refs`.
    assert_eq!(
        refused(PlanAdmission {
            parts: Vec::new(),
            base_refs: json!([]),
            ..clean.clone()
        })
        .as_deref(),
        Some("an admission inserts at least one part step")
    );
    // (4) `base_refs` an object of strings (empty allowed, P-2).
    let refs = "an admitted plan's base_refs is an object of repo ids to commit strings";
    for bad in [json!([]), json!({"r": 1}), json!(null), json!("abc")] {
        assert_eq!(
            refused(PlanAdmission {
                base_refs: bad.clone(),
                ..clean.clone()
            })
            .as_deref(),
            Some(refs),
            "{bad}"
        );
    }
    assert_eq!(
        refused(PlanAdmission {
            base_refs: json!({}),
            ..clean.clone()
        }),
        None
    );
    // (5) A NUL in a commit string or a repo key.
    for bad in [json!({"r": "a\u{0}"}), json!({"r\u{0}": "a"})] {
        assert_eq!(
            refused(PlanAdmission {
                base_refs: bad,
                ..clean.clone()
            }),
            Some(super::has_nul("run_plan.base_refs"))
        );
    }
    // (6) Per part: run_step_refusal first (a stage part at 5)…
    let with_part = |edit: &dyn Fn(&mut crate::model::NewRunStep)| {
        let mut admission = clean.clone();
        edit(&mut admission.parts[0]);
        admission
    };
    assert_eq!(
        refused(with_part(&|part| {
            part.role = StepRole::Stage;
            part.run_id = RunId::new();
        }))
        .as_deref(),
        Some("a stage step sits at position -5, -4, -3, -2 or -1, not 5")
    );
    // …then the role…
    let part = clean.parts[0].id;
    assert_eq!(
        refused(with_part(&|part| part.role = StepRole::Step)),
        Some(super::step_not_a_part(part, StepRole::Step))
    );
    // …then the run…
    assert_eq!(
        refused(with_part(&|part| {
            part.run_id = RunId::new();
            part.parent_step_id = Some(StepId::new());
        })),
        Some(super::part_of_another_run(part, clean.run_id))
    );
    // …then the parent.
    assert_eq!(
        refused(with_part(&|part| part.parent_step_id = Some(StepId::new()))),
        Some(super::part_of_another_planner(part, clean.planner_step_id))
    );
    // A later part is judged too, after the first passes.
    let mut second = clean.clone();
    let mut extra = second.parts[0].clone();
    extra.id = StepId::new();
    extra.position = 6;
    extra.role = StepRole::Integrate;
    extra.parent_step_id = None;
    let extra_id = extra.id;
    second.parts.push(extra);
    assert_eq!(
        refused(second),
        Some(super::step_not_a_part(extra_id, StepRole::Integrate))
    );
    // A `Proposed` plan has no plan shape to judge.
    assert_eq!(
        refused(PlanAdmission {
            plan: PlanToAdmit::Proposed(crate::model::RunPlanId::new()),
            ..clean.clone()
        }),
        None
    );
}

/// MOD-139 M2 D9 (blueprint §1.3): each admission sentence's exact bytes.
#[test]
fn the_admission_sentences_are_pinned() {
    use crate::model::{PlanStatus, RunId, RunPlanId, StepId, StepRole, StepStatus};
    let (plan, step, run, planner) = (RunPlanId::new(), StepId::new(), RunId::new(), StepId::new());
    assert_eq!(
        super::admission_plan_mismatch(plan),
        format!("plan {plan} names another run or planner step than its admission")
    );
    assert_eq!(
        super::step_not_a_part(step, StepRole::Planner),
        format!("step {step} is a planner step; an admission inserts part steps only")
    );
    assert_eq!(
        super::part_of_another_run(step, run),
        format!("part step {step} is not a step of run {run}")
    );
    assert_eq!(
        super::part_of_another_planner(step, planner),
        format!("part step {step} is not under planner step {planner}")
    );
    assert_eq!(
        super::planner_not_running(planner, StepStatus::Pending),
        format!("planner step {planner} is pending; an admission needs it running")
    );
    assert_eq!(
        super::plan_not_this_planners(plan, planner),
        format!("plan {plan} is not a plan of planner step {planner}")
    );
    assert_eq!(
        super::plan_not_proposed(plan, PlanStatus::Abandoned),
        format!("plan {plan} is abandoned; only a proposed plan is admitted")
    );
    assert_eq!(
        super::planner_already_admitted(planner, 0),
        format!("planner step {planner} already admitted plan revision 0")
    );
}

/// MOD-166 D4 step 3b: the stamps keep the requested order, drop an uncited key, a repeat
/// and a key two distinct requirements share (a requirement cited twice is one), and stop
/// at `MEMORY_STAMPS_MAX`.
#[test]
fn run_memory_stamps_keeps_unambiguous_cited_keys_in_order() {
    use crate::model::{MEMORY_STAMPS_MAX, RequirementId, RequirementStamp};

    let stamp = |key: &str, version: i32| RequirementStamp {
        requirement_id: RequirementId::new(),
        key: key.to_owned(),
        version,
    };
    let (a, b, shared_1, shared_2) = (
        stamp("R-A-1", 3),
        stamp("R-B-1", 1),
        stamp("R-S-1", 1),
        stamp("R-S-1", 2),
    );
    let cited = vec![a.clone(), b.clone(), a.clone(), shared_1, shared_2];
    let requested: Vec<String> = ["R-B-1", "R-X-9", "R-S-1", "R-A-1", "R-B-1"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        super::run_memory_stamps(&requested, &cited),
        vec![b, a],
        "cited keys once each in the order named; the shared key and the uncited one dropped"
    );

    let many: Vec<RequirementStamp> = (0..7).map(|n| stamp(&format!("R-M-{n}"), 1)).collect();
    let keys: Vec<String> = many.iter().map(|row| row.key.clone()).collect();
    assert_eq!(
        super::run_memory_stamps(&keys, &many),
        many[..MEMORY_STAMPS_MAX].to_vec(),
        "at most MEMORY_STAMPS_MAX, the first named"
    );
}

/// MOD-166 M3 R1a L3: the facts keys are trimmed, blank ones and repeats dropped, in order;
/// more than `MEMORY_STAMPS_MAX` distinct is refused, and a huge list is refused as soon as
/// the count passes the bound, never compared whole.
#[test]
fn memory_fact_keys_drops_blanks_and_repeats_and_stops_early() {
    use crate::model::MEMORY_STAMPS_MAX;

    let owned = |keys: &[&str]| keys.iter().map(|key| (*key).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        super::memory_fact_keys(&owned(&["", " R-A-1 ", "  ", "R-B-1", "R-A-1", "\t\n"])),
        Ok(owned(&["R-A-1", "R-B-1"])),
        "trimmed, blanks and repeats dropped, in order"
    );
    assert_eq!(
        super::memory_fact_keys(&owned(&["", " "])),
        Ok(Vec::new()),
        "only blanks is no key"
    );
    let five = owned(&["a", "", "b", "c", " ", "d", "e", "a", ""]);
    assert_eq!(
        super::memory_fact_keys(&five).map(|keys| keys.len()),
        Ok(MEMORY_STAMPS_MAX),
        "blanks do not count towards the bound"
    );
    assert_eq!(
        super::memory_fact_keys(&owned(&["a", "b", "c", "d", "e", "f"])),
        Err(super::memory_stamps_too_many()),
    );
    let huge: Vec<String> = (0..1_000_000).map(|n| format!("R-H-{n}")).collect();
    assert_eq!(
        super::memory_fact_keys(&huge),
        Err(super::memory_stamps_too_many()),
        "a huge list is refused at the sixth distinct key"
    );
}

/// MOD-166 D4 step 3a: a pin is a non-blank commit and 1 to 5 distinct normalised paths.
#[test]
fn memory_pin_is_well_formed_wants_a_commit_and_normalised_paths() {
    use crate::model::{NewMemoryPin, RepoId};

    let pin = |commit: &str, paths: &[&str]| NewMemoryPin {
        repo_id: RepoId::new(),
        commit: commit.to_owned(),
        paths: paths.iter().map(|path| (*path).to_owned()).collect(),
    };
    assert!(super::memory_pin_is_well_formed(&pin(
        "abc",
        &["src/lib.rs"]
    )));
    assert!(super::memory_pin_is_well_formed(&pin(
        "abc",
        &["a", "b", "c", "d", "e"]
    )));
    for (commit, paths) in [
        (" ", &["src/lib.rs"][..]),
        ("abc", &[][..]),
        ("abc", &["a", "b", "c", "d", "e", "f"][..]),
        ("abc", &["./src/lib.rs"][..]),
        ("abc", &["src/../lib.rs"][..]),
        ("abc", &["src/./lib.rs"][..]),
        ("abc", &["."][..]),
        ("abc", &["src/lib.rs", "docs/a.md", "src/lib.rs"][..]),
    ] {
        assert!(
            !super::memory_pin_is_well_formed(&pin(commit, paths)),
            "{commit:?} {paths:?} is refused"
        );
    }
}
