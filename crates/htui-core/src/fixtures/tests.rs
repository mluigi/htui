//! Tests of `fixtures`.
#![cfg(test)]

use super::{DemoData, demo_at, demo_data, demo_uuid, ids};
use crate::model::{
    Project, ProjectId, Requirement, RequirementId, Resolution, Status, StepGraphId,
};
use serde_json::json;
use std::collections::{HashMap, HashSet};

/// MOD-26 D7 (B-3): the demo registry's personas are the two seed files, re-stamped with the
/// fixture's ids and epoch, the way `agents()` re-stamps the agent seeds.
#[test]
fn the_fixture_personas_are_the_seeds_re_stamped() {
    let personas = demo_data().personas;
    let names: Vec<&str> = personas.iter().map(|row| row.name.as_str()).collect();
    assert_eq!(names, ["reviewer", "architect"]);
    let fixture_ids: Vec<_> = personas.iter().map(|row| row.id).collect();
    assert_eq!(fixture_ids, [ids::PERSONA_REVIEWER, ids::PERSONA_ARCHITECT]);
    for (row, seed) in personas
        .iter()
        .zip(crate::model::persona::seed_rows(super::epoch()))
    {
        assert_eq!(
            (row.created_at, row.updated_at),
            (super::epoch(), super::epoch()),
            "{}",
            row.name
        );
        assert_eq!(
            (&row.name, &row.description, &row.body),
            (&seed.name, &seed.description, &seed.body)
        );
        assert_eq!(
            (&row.tools, &row.permission),
            (&seed.tools, &seed.permission)
        );
    }
}

#[test]
fn demo_uuid_matches_the_blueprint() {
    assert_eq!(
        demo_uuid(1, 0).hyphenated().to_string(),
        "01a06490-b7e8-7000-8000-000000000100"
    );
    assert_eq!(
        demo_uuid(8, 3).hyphenated().to_string(),
        "01a06490-d343-7000-8000-000000000803"
    );
    assert_eq!(demo_uuid(4, 2).get_version_num(), 7, "v7 shaped");
}

/// MOD-9 D59 (plan R-23): the demo loader (`htui-store`'s `pg/demo.rs`) writes none of the
/// four `0007_skill_attachments.sql` columns, so Postgres reads their defaults. A fixture row
/// that differed would make `inherent_prompt_reads_answer_the_fixture` compare two different
/// stores.
#[test]
fn demo_skill_rows_use_the_column_defaults() {
    let data = demo_data();
    for binding in &data.skill_bindings {
        assert_eq!(
            (
                binding.activation,
                binding.globs.is_empty(),
                binding.languages.is_empty()
            ),
            (crate::model::Activation::Always, true, true),
            "the demo loader writes no activation, globs or languages: {binding:?}"
        );
    }
    for version in &data.skill_versions {
        assert_eq!(
            version.source,
            serde_json::json!({}),
            "the demo loader writes no source: {version:?}"
        );
    }
}

#[test]
fn demo_at_is_anchored_at_the_first_of_september() {
    assert_eq!(demo_at(0, 0).to_rfc3339(), "2026-09-01T00:00:00+00:00");
    assert_eq!(demo_at(1, 9).to_rfc3339(), "2026-09-02T09:00:00+00:00");
}

#[test]
fn every_id_is_distinct() {
    let data = demo_data();
    let mut seen = HashSet::new();
    let mut push = |uuid: uuid::Uuid| assert!(seen.insert(uuid), "duplicate fixture id {uuid}");
    for row in &data.items {
        push(row.id.as_uuid());
    }
    for row in &data.kinds {
        push(row.id.as_uuid());
    }
    for row in &data.graphs {
        push(row.id.as_uuid());
    }
    for row in &data.phases {
        push(row.id.as_uuid());
    }
    for row in &data.templates {
        push(row.id.as_uuid());
    }
    for row in &data.documents {
        push(row.id.as_uuid());
    }
    for row in &data.notes {
        push(row.id.as_uuid());
    }
    for row in &data.runs {
        push(row.id.as_uuid());
    }
    for row in &data.steps {
        push(row.id.as_uuid());
    }
    for row in &data.requirement_areas {
        push(row.id.as_uuid());
    }
    for row in &data.requirements {
        push(row.id.as_uuid());
    }
}

/// The demo registry is **every** seed row, one fixture id each.
///
/// [`super::agents`] used to pair the seed rows with a fixed id array by `zip`, which is
/// silently lossy in whichever direction is shorter: a seed row past the end of the array
/// vanished, and the demo store would have come up holding a registry smaller than the one a
/// real box seeds — every fixture-based test then passing over the wrong registry. This is the
/// guard, and it is why the array and the rows are length-checked before they are paired.
#[test]
fn the_demo_registry_carries_one_row_per_seed() {
    let data = demo_data();
    let seeds = crate::model::agent::seed_rows(super::epoch());

    assert_eq!(
        data.agents.len(),
        seeds.len(),
        "the fixture drops no seed row"
    );
    let names: Vec<&str> = data.agents.iter().map(|row| row.name.as_str()).collect();
    assert_eq!(names, ["claude", "agy", "claude-cli"]);
    assert_eq!(
        data.agents.iter().map(|row| row.id).collect::<Vec<_>>(),
        [ids::AGENT_CLAUDE, ids::AGENT_AGY, ids::AGENT_CLAUDE_CLI],
        "in seed order, each under its own fixture id"
    );
}

#[test]
fn counters_sit_above_every_minted_number() {
    let data: DemoData = demo_data();
    for item in &data.items {
        let key = (item.project_id, item.key_prefix.clone());
        let last = data.item_key_counter.get(&key).copied().unwrap_or(0);
        assert!(
            last >= item.key_number,
            "counter for {key:?} is {last}, below {}",
            item.key_number
        );
    }
    assert_eq!(
        data.item_key_counter.len(),
        10,
        "one counter row per (project, prefix) in use"
    );
}

/// MOD-38 blueprint §8: the requirement mint continues from the fixture's counters, so no
/// counter sits below a number a fixture requirement already holds. Nested rows carry no
/// `number`: [`child_counters_sit_at_every_parent_s_highest_child`] covers them.
#[test]
fn requirement_counters_sit_above_every_minted_number() {
    let data: DemoData = demo_data();
    for requirement in data.requirements.iter().filter(|row| !row.is_nested()) {
        let last = data
            .requirement_key_counter
            .get(&requirement.area_id)
            .copied()
            .unwrap_or(0);
        let number = requirement
            .number
            .expect("a top-level requirement has a number");
        assert!(
            last >= number,
            "counter for {} is {last}, below {number}",
            requirement.area_code,
        );
    }
    assert_eq!(
        data.requirement_key_counter.len(),
        data.requirement_areas.len(),
        "one counter row per area"
    );
}

/// MOD-149 D5 over the fixture (MOD-118 M1 D15): a parent's child counter is its highest
/// `child_number`, so the next nested mint continues; only parents hold a counter.
#[test]
fn child_counters_sit_at_every_parent_s_highest_child() {
    let data: DemoData = demo_data();
    let mut highest: HashMap<RequirementId, i32> = HashMap::new();
    for row in data.requirements.iter().filter(|row| row.is_nested()) {
        let parent = row.refines_id.expect("a nested row names its parent");
        let n = row.child_number.expect("a nested row has a child number");
        let slot = highest.entry(parent).or_insert(0);
        *slot = (*slot).max(n);
    }
    assert_eq!(data.requirement_child_counter, highest);
    assert_eq!(
        data.requirement_child_counter,
        HashMap::from([(ids::REQ_PLT_1, 1), (ids::REQ_DRV_1, 2)])
    );
}

/// MOD-149 D4 over the fixture: a child shares its parent's project and area and its key
/// continues the parent's; `R-DRV-1` is top-level in a member project of the workspace whose
/// scope row holds `W-PLT-1`, the one cross-owner split; parents come before their children.
#[test]
fn the_nested_rows_obey_mint_s_reach_rules() {
    let data: DemoData = demo_data();
    let row = |id: RequirementId| {
        data.requirements
            .iter()
            .find(|row| row.id == id)
            .expect("a fixture requirement")
    };
    for (index, child) in data.requirements.iter().enumerate() {
        let Some(parent_id) = child.refines_id else {
            continue;
        };
        let parent = row(parent_id);
        assert!(
            data.requirements[..index].iter().any(|r| r.id == parent_id),
            "{} follows its parent {}",
            child.key,
            parent.key
        );
        if child.is_nested() {
            assert_eq!(child.project_id, parent.project_id, "{}", child.key);
            assert_eq!(child.area_id, parent.area_id, "{}", child.key);
            assert_eq!(
                child.key,
                Requirement::child_key(&parent.key, child.child_number.expect("a child number"))
            );
        }
    }
    let split = row(ids::REQ_DRV_1);
    let target = row(ids::REQ_PLT_1);
    assert!(!split.is_nested(), "R-DRV-1 is top-level");
    assert_eq!(split.key, "R-DRV-1");
    assert_eq!(target.key, "W-PLT-1");
    assert_eq!(row(ids::REQ_PLT_1_1).key, "W-PLT-1.1");
    assert_eq!(row(ids::REQ_DRV_1_1).key, "R-DRV-1.1");
    assert_eq!(row(ids::REQ_DRV_1_2).key, "R-DRV-1.2");
    let workspace = data
        .projects
        .iter()
        .find(|project| project.id == target.project_id)
        .and_then(|project| project.owner_workspace_id)
        .expect("W-PLT-1 sits in a workspace's scope row");
    assert!(
        data.workspace_projects
            .iter()
            .any(|m| m.workspace_id == workspace && m.project_id == split.project_id),
        "R-DRV-1's project is a member of W-PLT-1's workspace"
    );
    let crossing: Vec<&str> = data
        .requirements
        .iter()
        .filter(|row| {
            row.refines_id
                .is_some_and(|parent| row_project(&data, parent) != row.project_id)
        })
        .map(|row| row.key.as_str())
        .collect();
    assert_eq!(crossing, ["R-DRV-1"], "one cross-owner split");
}

fn row_project(data: &DemoData, id: RequirementId) -> ProjectId {
    data.requirements
        .iter()
        .find(|row| row.id == id)
        .map(|row| row.project_id)
        .expect("a fixture requirement")
}

/// Plan D11: `R-ENT-1` is at v2 after `ANA-2` amended it, so `ANA-1`'s citation stamped at v1
/// is the demo's one suspect citation. The tombstoned `FEAT-2` row does not count.
#[test]
fn the_fixture_has_one_suspect_citation() {
    let data = demo_data();
    let suspect: Vec<_> = data
        .item_requirements
        .iter()
        .filter(|citation| citation.deleted_at.is_none())
        .filter(|citation| {
            data.requirements
                .iter()
                .find(|row| row.id == citation.requirement_id)
                .expect("every citation names a fixture requirement")
                .makes_suspect(citation.requirement_version)
        })
        .map(|citation| (citation.item_id, citation.requirement_id))
        .collect();
    assert_eq!(suspect, [(ids::HTUI_ANA_1, ids::REQ_ENT_1)]);
}

/// ANA-11 §4.2: the one closed demo item closed through close-out as `done` (MOD-38 T1).
#[test]
fn fix_1_is_closed_as_done() {
    let data = demo_data();
    let fix = data
        .items
        .iter()
        .find(|item| item.id == ids::HTUI_FIX_1)
        .expect("FIX-1 is a fixture item");
    assert_eq!(fix.status, Status::Closed);
    assert_eq!(fix.resolution, Some(Resolution::Done));
}

/// MOD-144 (PD11): every derived [`ItemState`](crate::model::ItemState) appears somewhere in
/// the demo, each item's state read from its status and its latest graph run.
///
/// MOD-133 M2 E9: but `landing` and `landing refused`. The demo holds no repo, integration or
/// `run_step_commit` (plan D110), and both `done` demo items have live `blocked_by`
/// dependents, so planting a record would move rows the TUI snapshots pin. The conformance
/// cases and the cache's case cover those two states instead, seeding records through the
/// store.
#[test]
fn every_item_state_appears_in_the_demo() {
    use crate::model::{ItemState, latest_graph_run};
    let data = demo_data();
    let state_of = |item: &crate::model::Item| {
        let runs = data.runs.iter().filter(|run| run.item_id == Some(item.id));
        ItemState::of(item.status, latest_graph_run(runs).map(|run| run.status))
    };
    for state in ItemState::ALL
        .iter()
        .filter(|state| !matches!(state, ItemState::Landing | ItemState::LandRefused))
    {
        assert!(
            data.items.iter().any(|item| state_of(item) == *state),
            "the backlog renders every item state: {state} is missing"
        );
    }
    for status in Status::ALL {
        assert!(
            data.items
                .iter()
                .any(|item| item.project_id == ids::PROJECT_HTUI && item.status == *status),
            "the htui project carries every stored status: {status} is missing"
        );
    }
    let expected = [
        (ids::HTUI_ANA_1, ItemState::Done),
        (ids::HTUI_ANA_2, ItemState::Open),
        (ids::HTUI_FEAT_1, ItemState::Running),
        (ids::HTUI_FEAT_2, ItemState::Blocked),
        (ids::HTUI_FEAT_3, ItemState::Queued),
        (ids::HTUI_FIX_1, ItemState::Closed),
        (ids::HTUI_TOOL_1, ItemState::NeedsYou),
        (ids::HTUI_CLEAN_1, ItemState::Failed),
        (ids::AGY_ANA_1, ItemState::Done),
        (ids::AGY_FEAT_1, ItemState::Open),
        (ids::AGY_FIX_1, ItemState::Open),
        (ids::VULKAN_FEAT_1, ItemState::Stopped),
        (ids::VULKAN_TOOL_1, ItemState::Open),
    ];
    let actual: Vec<_> = data
        .items
        .iter()
        .map(|item| (item.id, state_of(item)))
        .collect();
    assert_eq!(actual, expected);
}

/// PD11, `uq_run_item_live`: at most one live graph run per item, and every live run the
/// demo adds for MOD-144 executes nowhere and holds no lease.
#[test]
fn the_demo_holds_one_live_graph_run_per_item_at_most() {
    let data = demo_data();
    for item in &data.items {
        let live = data
            .runs
            .iter()
            .filter(|run| run.item_id == Some(item.id) && run.status.is_active())
            .count();
        assert!(live <= 1, "{} has {live} live graph runs", item.key);
    }
    for run in [ids::RUN_4, ids::RUN_5, ids::RUN_8] {
        let row = data
            .runs
            .iter()
            .find(|row| row.id == run)
            .expect("a fixture run");
        assert_eq!(row.executing_box_id, None);
        assert_eq!(row.lease_box_id, None);
        assert_eq!(row.lease_expires_at, None);
    }
}

#[test]
fn each_project_carries_the_five_seeded_kinds() {
    let data = demo_data();
    for (project_id, ..) in super::PROJECT_SPECS {
        let kinds = data
            .kinds
            .iter()
            .filter(|kind| kind.project_id == project_id)
            .count();
        assert_eq!(kinds, 5, "R-ENT-6 seeds five kinds per project");
    }
    // MOD-147 D5: each scope row carries exactly one kind, `WS`.
    for (_, scope_id, ..) in super::SCOPE_SPECS {
        let prefixes: Vec<&str> = data
            .kinds
            .iter()
            .filter(|kind| kind.project_id == scope_id)
            .map(|kind| kind.prefix.as_str())
            .collect();
        assert_eq!(
            prefixes,
            ["WS"],
            "a scope row is seeded with the WS kind only"
        );
    }
    assert_eq!(
        data.graphs.len(),
        17,
        "one default graph per kind: 3 × 5 + 2 scope rows × 1"
    );
    assert_eq!(
        data.phases.len(),
        49,
        "fifteen phases per project, two per scope row"
    );
    assert_eq!(
        data.edges.len(),
        46,
        "fourteen edges per project, two per scope row"
    );
    assert_eq!(
        data.templates.len(),
        50,
        "one template version per default template name per project and scope row"
    );
}

/// MOD-147: each demo workspace has one scope row — `@<slug>`, type `workspace`, owned by the
/// workspace, named after it — and no workspace lists one as a member.
#[test]
fn each_workspace_has_one_scope_row_outside_membership() {
    let data = demo_data();
    for workspace in &data.workspaces {
        let rows: Vec<&Project> = data
            .projects
            .iter()
            .filter(|project| project.owner_workspace_id == Some(workspace.id))
            .collect();
        assert_eq!(rows.len(), 1, "`{}` has one scope row", workspace.slug);
        let row = rows[0];
        assert_eq!(row.slug, crate::seed::scope_row_slug(&workspace.slug));
        assert_eq!(row.name, workspace.name);
        assert_eq!(row.project_type, crate::seed::SCOPE_ROW_TYPE);
        assert_eq!(row.settings, json!({}));
        assert_eq!(
            (row.secret_provider.as_deref(), row.secret_scope.as_deref()),
            (None, None)
        );
        assert!(
            data.workspace_projects
                .iter()
                .all(|link| link.project_id != row.id),
            "a scope row joins no workspace"
        );
    }
    assert_eq!(
        data.projects
            .iter()
            .filter(|project| project.owner_workspace_id.is_some())
            .map(|project| project.id)
            .collect::<Vec<_>>(),
        [ids::PROJECT_SCOPE_PLATFORM, ids::PROJECT_SCOPE_GRAPHICS]
    );
    for project in &data.projects {
        assert_eq!(
            project.owner_workspace_id.is_some(),
            crate::seed::is_scope_row_slug(&project.slug),
            "`{}`: owner set <=> `@` slug",
            project.slug
        );
    }
}

/// The demo corpus is the shipped bodies, not a stand-in: `fixtures.rs` seeds from
/// [`crate::prompt::DEFAULT_TEMPLATES`] (plan D104).
///
/// Before this, every fixture body was `"You are running the `{name}` phase.\n\n{{item}}\n"` —
/// one placeholder, so no fixture ever exercised a section and no golden prompt could.
#[test]
fn ten_templates_per_project_from_the_default_bodies() {
    let data = demo_data();
    let expected: Vec<&str> = crate::prompt::DEFAULT_TEMPLATES
        .iter()
        .map(|(name, ..)| *name)
        .collect();

    for (project_id, ..) in super::PROJECT_SPECS {
        let names: Vec<&str> = data
            .templates
            .iter()
            .filter(|template| template.project_id == project_id)
            .map(|template| template.name.as_str())
            .collect();
        assert_eq!(names, expected, "ten per project, in order");
    }
    for (_, scope_id, ..) in super::SCOPE_SPECS {
        let names: Vec<&str> = data
            .templates
            .iter()
            .filter(|template| template.project_id == scope_id)
            .map(|template| template.name.as_str())
            .collect();
        assert_eq!(names, expected, "ten per scope row, in order (MOD-147 D5)");
    }

    for template in &data.templates {
        let role = crate::prompt::TemplateRole::of_name(&template.name);
        assert_eq!(
            Some(template.body.as_str()),
            crate::prompt::body_of(&template.name),
            "`{}` is not the shipped body",
            template.name
        );
        crate::prompt::parse(role, &template.body)
            .unwrap_or_else(|error| panic!("`{}` does not parse: {error}", template.name));
        assert_eq!(template.version, 1, "one version each (§5.10)");
    }
}

/// The fixture's phases are `seed::KINDS`' rows and not a second table that happens to look
/// like them (plan D2): same names, same `input_kinds`, same `gate_hard`, graph by graph.
///
/// The named id is pinned alongside because the phase strides are what place it: a stride
/// edit that shifted [`ids::PHASE_HTUI_IMPLEMENT`] onto `feature`'s `review` would leave
/// every count right and the `skill_binding` row pointing at the wrong step.
#[test]
fn the_fixture_phases_are_the_seed_rows() {
    let data = demo_data();
    for (kind_index, kind) in crate::seed::KINDS.iter().enumerate() {
        let graph_id =
            StepGraphId::from_uuid(demo_uuid(super::class::STEP_GRAPH, kind_index as u8));
        let got: Vec<(&str, Vec<&str>, bool)> = data
            .phases
            .iter()
            .filter(|phase| phase.graph_id == graph_id)
            .map(|phase| {
                (
                    phase.name.as_str(),
                    phase.input_kinds.iter().map(String::as_str).collect(),
                    phase.gate_hard,
                )
            })
            .collect();
        let want: Vec<(&str, Vec<&str>, bool)> = kind
            .phases
            .iter()
            .map(|phase| (phase.name, phase.input_kinds.to_vec(), phase.gate_hard))
            .collect();
        assert_eq!(got, want, "`{}`'s graph is the seed's", kind.name);
    }

    let implement = data
        .phases
        .iter()
        .find(|phase| phase.id == ids::PHASE_HTUI_IMPLEMENT)
        .expect("the named fixture phase");
    assert_eq!(implement.name, "implement");
    assert_eq!(
        implement.input_kinds,
        ["plan", "review"],
        "ANA-2 §4.1's amendment, in the fixture the snapshots render"
    );
}

/// `demo_uuid` is a pure function of `(class, n)`, so the per-project stride **is** the id
/// space: a stride below the number of templates per project makes project *i*'s first
/// template share a primary key with project *i−1*'s last ones, and `load_demo` fails on the
/// second insert. At eight names the two numbers agreed by accident; at ten they only agree
/// because the stride is `DEFAULT_TEMPLATES.len()` (blueprint E-5).
#[test]
fn template_ids_are_distinct_across_projects() {
    let data = demo_data();
    let ids: HashSet<uuid::Uuid> = data
        .templates
        .iter()
        .map(|template| template.id.as_uuid())
        .collect();
    assert_eq!(
        ids.len(),
        data.templates.len(),
        "three projects and two scope rows × ten templates is fifty distinct \
             `prompt_template` ids"
    );
    assert_eq!(ids.len(), 50);
}

/// The `implement` step is the one fixture step with a `run_step.trim_record`, and plan
/// D106's two projection fields are what the Runs pane renders from it (T68).
///
/// Pinned as a pair rather than as two numbers because the pane renders them as one string:
/// a record that lost its trimmed sections would still show `~36k` and look right.
#[test]
fn step_impl_carries_a_trim_record_the_runs_pane_can_render() {
    let data = demo_data();
    let with_record: Vec<_> = data
        .steps
        .iter()
        .filter(|step| step.trim_record.is_some())
        .map(|step| step.id)
        .collect();
    assert_eq!(
        with_record,
        [ids::STEP_IMPL],
        "exactly one fixture step carries a record, so the Runs snapshot shows the marker \
             on one row and the absence of one on the other three"
    );
    let step = data
        .steps
        .iter()
        .find(|step| step.id == ids::STEP_IMPL)
        .expect("the demo run has an `implement` step");
    assert_eq!(
        crate::model::prompt_summary(step.trim_record.as_ref()),
        (Some(35_988), true),
        "D106's projection of the golden record: `~36k` and the `!`"
    );
}

/// Plan D13's two corrections: `run_step.attempt` is 1-based everywhere, and every `graph`
/// run carries a §5.1 snapshot rather than the `NULL` the pre-`0003` rows had.
#[test]
fn every_graph_run_carries_a_snapshot_and_counts_its_attempts_from_one() {
    let data = demo_data();
    let attempts: Vec<i32> = data.steps.iter().map(|step| step.attempt).collect();
    assert!(
        attempts.iter().all(|attempt| *attempt == 1),
        "ANA-2 §4.4 counts attempts from one, got {attempts:?}"
    );
    for run in &data.runs {
        assert_eq!(
            run.kind,
            crate::model::RunKind::Graph,
            "the fixture holds graph runs only"
        );
        let snapshot: crate::model::GraphSnapshot = serde_json::from_value(
            run.graph_snapshot
                .clone()
                .unwrap_or_else(|| panic!("run {} carries a snapshot", run.id)),
        )
        .expect("the fixture snapshot decodes as §5.1's type");
        assert_eq!(
            snapshot.v,
            crate::model::GraphSnapshot::V1,
            "run {}: the fixture's runs predate MOD-138 (F4), so their snapshots are v1",
            run.id
        );
        assert_eq!(
            snapshot.phases.len(),
            4,
            "run {}: the `feature` graph's four phases",
            run.id
        );
        assert!(
            snapshot
                .phases
                .iter()
                .all(|phase| phase.candidates.len() == 1),
            "run {}: one candidate per phase",
            run.id
        );
    }
}

/// Blueprint F-P: `ANA-1` owns a finished fan-out run, the only fixture rows that carry a
/// `selected` verdict and the only step-produced documents outside `FEAT-1`.
#[test]
fn ana_1_owns_a_finished_fan_out_run_with_a_winner_and_a_loser() {
    let data = demo_data();
    let run = data
        .runs
        .iter()
        .find(|run| run.id == ids::RUN_3)
        .expect("the fixture holds the ANA-1 fan-out run");
    assert_eq!(
        (run.item_id, run.status),
        (Some(ids::HTUI_ANA_1), crate::model::RunStatus::Done),
        "RUN_3 is a finished run of ANA-1"
    );

    let steps: Vec<_> = data
        .steps
        .iter()
        .filter(|step| step.run_id == ids::RUN_3)
        .collect();
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.id, step.fanout_index, step.selected, step.status))
            .collect::<Vec<_>>(),
        vec![
            (
                ids::STEP_R3_RESEARCH_A,
                0,
                Some(true),
                crate::model::StepStatus::Done
            ),
            (
                ids::STEP_R3_RESEARCH_B,
                1,
                Some(false),
                crate::model::StepStatus::Superseded
            ),
        ],
        "the winner sorts before the loser and only the winner is `selected`"
    );

    let research: Vec<_> = data
        .documents
        .iter()
        .filter(|row| row.item_id == ids::HTUI_ANA_1 && row.kind == "research")
        .map(|row| (row.id, row.version, row.produced_by_step_id))
        .collect();
    assert_eq!(
        research,
        vec![
            (ids::DOC_ANA_1_RESEARCH, 1, None),
            (ids::DOC_ANA_1_RESEARCH_V2, 2, Some(ids::STEP_R3_RESEARCH_A)),
            (ids::DOC_ANA_1_RESEARCH_V3, 3, Some(ids::STEP_R3_RESEARCH_B)),
        ],
        "hand-written v1, the winner's v2 and the loser's v3: what `resolve_inputs` has to \
             rank and `documents_of_kinds` has to ignore"
    );
}

/// The fixture record **is** `prompt::fixtures::demo_trim_record()`, byte for byte but for `v`
/// and `undigested` (MOD-9 D118: written before `0008`, it stays `v 2`; the assembler writes
/// `v 5`; `undigested` (v 4) postdates the literal, MOD-33 D270, and v 5's `memory` is absent
/// from a memory-less record, MOD-163 D17).
///
/// It is spelled out as a literal rather than computed because `crate::fixtures` is the
/// `demo` feature and `crate::prompt::fixtures` is `test-support`, and the `htui` binary
/// builds the first without the second (`htui/Cargo.toml`). This test is the seam between
/// the two: it fails the moment `assemble()`, the oversize spec or the estimator move, which
/// is the only thing that keeps the demo's `~36k` an assembler output rather than a number
/// somebody typed.
#[cfg(feature = "test-support")]
#[test]
fn step_impl_carries_the_golden_trim_record() {
    let data = demo_data();
    let step = data
        .steps
        .iter()
        .find(|step| step.id == ids::STEP_IMPL)
        .expect("the demo run has an `implement` step");
    let mut live = crate::prompt::fixtures::demo_trim_record()
        .to_value(&crate::scrub::MinimalScrubber::new([]))
        .expect("the demo record is plain data and carries nothing credential-shaped");
    // MOD-9 D118: the demo's record was written before `0008`, so it stays `v 2` while the
    // assembler writes `v 5`; v 3 only adds reasons and an optional `path` it does not use,
    // v 4 adds `undigested`, stripped below, and v 5's `memory` is absent from a memory-less
    // record (MOD-163 D17). Every other byte is still the assembler's.
    assert_eq!(
        step.trim_record.as_ref().map(|record| &record["v"]),
        Some(&serde_json::json!(2)),
        "MOD-9 D118: the demo record predates 0008 and stays v 2"
    );
    live["v"] = serde_json::json!(2);
    // MOD-33 D270: `undigested` is v 4's; the demo literal predates it.
    live.as_object_mut()
        .expect("a record is an object")
        .remove("undigested");
    assert_eq!(
        step.trim_record.as_ref(),
        Some(&live),
        "the fixture literal and the assembler's own record must not drift"
    );
}

/// ANA-5 §5.2's `sections[]` names a section by its vocabulary — `documents:<kind>` for a
/// document block — not by the bare kind. The demo `prompt` payload is the only place in the
/// tree that spells one out, and MOD-2's assembler now owns the spelling.
#[test]
fn the_demo_prompt_payload_uses_the_section_vocabulary() {
    let data = demo_data();
    let prompt = data
        .events
        .iter()
        .find(|event| event.kind == crate::model::EventKind::Prompt)
        .expect("the fixture replay opens with the prompt");
    let names: Vec<&str> = prompt.payload["sections"]
        .as_array()
        .expect("`sections` is an array")
        .iter()
        .map(|section| section["name"].as_str().expect("a name per section"))
        .collect();
    assert_eq!(names, ["documents:prd", "skills"]);
}
