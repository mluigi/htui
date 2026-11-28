//! The `resolve_chain` topic of `tests`.
#![cfg(test)]

use super::*;

/// The test this module was written against (plan D9, blueprint H-2/H-17).
///
/// The vector is asserted in a crate-scoped run *and* in a workspace run, which is what makes
/// the `preserve_order` divergence visible if it ever returns: `serde_json`'s `preserve_order`
/// is feature-unified **on** under `cargo test --workspace` and **off** under
/// `cargo test -p htui-orch`, so a digest taken through `serde_json::Value` would differ
/// between the two invocations while both stayed green on their own.
#[tokio::test]
async fn feature_snapshot_topology_is_pinned() {
    let store = MemStore::demo();
    let resolved = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("the seeded feature graph resolves");
    // MOD-138 F14: the v1 digest of the same phases is unchanged, because the v2 node fields
    // are skipped at their defaults; that is D1's cross-build byte-identity proof.
    assert_eq!(
        super::super::topology(&resolved.snapshot.phases).expect("`SnapshotPhase` serialises"),
        FEATURE_TOPOLOGY,
        "{TOPOLOGY_MOVED}"
    );
    assert_eq!(
        resolved.snapshot.topology, FEATURE_TOPOLOGY_V2,
        "{TOPOLOGY_MOVED}"
    );
    assert_eq!(
        resolved.snapshot.topology,
        topology_v2(&resolved.snapshot.phases, &resolved.snapshot.edges)
            .expect("the snapshot serialises"),
        "the snapshot carries the v2 digest of its own phases and edges"
    );
    assert_eq!(resolved.snapshot.v, 2, "{TOPOLOGY_MOVED}");
}

/// `UNIQUE (graph_id, position)` permits gaps; the snapshot builder is what closes them
/// (`docs/ANA-2.md:269-272`).
#[tokio::test]
async fn positions_are_dense() {
    let store = store_with(|data| {
        for phase in &mut data.phases {
            if phase.graph_id == ids::GRAPH_HTUI_FEAT {
                // 0,1,2,3 becomes 0,10,20,30: same order, four gaps.
                phase.position *= 10;
            }
        }
    });
    let resolved = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("a gapped graph still resolves");
    let positions: Vec<i32> = resolved
        .snapshot
        .phases
        .iter()
        .map(|phase| phase.position)
        .collect();
    let names: Vec<&str> = resolved
        .snapshot
        .phases
        .iter()
        .map(|phase| phase.name.as_str())
        .collect();
    assert_eq!(positions, [0, 1, 2, 3]);
    assert_eq!(names, ["prd", "plan", "implement", "review"]);
}

/// MOD-12 D10 (ANA-2 §4.10, criterion 23): in auto mode a gate that is not hard is `never`,
/// whatever the phase says.
#[test]
fn auto_mode_downgrades_a_soft_gate_to_never() {
    for &gate in Gate::ALL {
        assert_eq!(
            effective_gate(RunMode::Auto, gate, false),
            Gate::Never,
            "an auto run skips a soft `{gate}`"
        );
    }
}

/// MOD-12 D10: a hard gate is kept in auto mode.
#[test]
fn auto_mode_keeps_a_hard_gate() {
    for &gate in Gate::ALL {
        assert_eq!(
            effective_gate(RunMode::Auto, gate, true),
            gate,
            "an auto run keeps a hard `{gate}`"
        );
    }
}

/// MOD-12 D10 (criterion 24): a manual run keeps every gate, hard or not.
#[test]
fn manual_mode_keeps_every_gate() {
    for &gate in Gate::ALL {
        for hard in [false, true] {
            assert_eq!(
                effective_gate(RunMode::Manual, gate, hard),
                gate,
                "a manual run keeps `{gate}` (gate_hard = {hard})"
            );
        }
    }
}

/// MOD-12 D10: an auto snapshot of the seeded `feature` graph keeps its hard phases' gates and
/// snapshots every other phase `never`; the mode is recorded on the snapshot.
#[tokio::test]
async fn an_auto_snapshot_downgrades_only_its_soft_phases() {
    let store = MemStore::demo();
    let item = feat_1(&store).await;
    let snapshot = resolve(
        &store,
        &TestSource::claude(&store),
        &item,
        RunMode::Auto,
        &BTreeMap::new(),
        None,
        ids::BOX,
        None,
    )
    .await
    .expect("the seeded feature graph resolves")
    .snapshot;
    assert_eq!(snapshot.mode, RunMode::Auto);
    assert!(
        snapshot.phases.iter().any(|phase| phase.gate_hard),
        "the seeded `feature` graph has a hard phase"
    );
    assert!(
        snapshot.phases.iter().any(|phase| !phase.gate_hard),
        "the seeded `feature` graph has a soft phase"
    );
    for phase in &snapshot.phases {
        let expected = if phase.gate_hard {
            phase.gate
        } else {
            Gate::Never
        };
        assert_eq!(
            phase.gate_effective, expected,
            "`{}` (gate_hard = {}) under auto mode",
            phase.name, phase.gate_hard
        );
    }
}

/// One assertion per row of ANA-2 §4.1's chain table (`docs/ANA-2.md:281-288`), against the
/// fixture's own values.
#[tokio::test]
async fn field_chains_walk_phase_project_app() {
    let store = MemStore::demo();
    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("the seeded feature graph resolves")
        .snapshot;
    let prd = &snapshot.phases[0];
    let implement = &snapshot.phases[2];

    // Copied straight off the row.
    assert_eq!(prd.fan_out, 1);
    assert_eq!(prd.retry_limit, 1);
    assert_eq!(prd.output_kind, "prd");
    assert_eq!(prd.verify_command, None, "every seeded phase has none");
    assert_eq!(implement.input_kinds, ["plan", "review"]);
    assert!(
        prd.gate_hard,
        "`feature.prd` is one of the three seeded true"
    );
    assert!(!implement.gate_hard);

    // `gate_effective`: a manual snapshot never downgrades.
    assert_eq!(prd.gate, Gate::Always);
    assert_eq!(prd.gate_effective, prd.gate);

    // `isolation`: the phase says nothing, so the project rung answers, and the seed leaves
    // that at the built-in `worktree`.
    assert_eq!(prd.isolation, Isolation::Worktree);
    assert_eq!(snapshot.settings.default_isolation, Isolation::Worktree);

    // `template_version`: the phase pins none, so the latest in the project wins — which the
    // seed writes as version 1.
    assert_eq!(prd.template.name, "prd");
    assert_eq!(prd.template.version, 1);

    // `token_budget`: the phase carries none and the demo project's settings blob carries
    // 120_000, so the project rung answers.
    assert_eq!(prd.token_budget, Some(120_000));

    // `deadline_seconds`: the phase carries none, and neither does the project nor
    // `app_setting`, so the built-in two hours answers.
    assert_eq!(prd.deadline_seconds, Some(7200));

    // `candidates`: rung 1, with `agent_name` denormalised off the registry.
    assert_eq!(prd.candidates.len(), 1);
    assert_eq!(prd.candidates[0].agent_id, ids::AGENT_CLAUDE);
    assert_eq!(prd.candidates[0].agent_name, "claude");
    assert_eq!(prd.candidates[0].model, "sonnet");

    // `judge_agent_id`: no phase judge and no project judge, so none — human selection.
    assert_eq!(prd.judge, None);

    // The `app_setting` rungs of the envelope.
    assert_eq!(snapshot.settings.max_fan_out, 4);
    assert_eq!(snapshot.settings.max_agents_per_run, 8);
    assert_eq!(snapshot.mode, RunMode::Manual);
    assert_eq!(snapshot.graph.id, ids::GRAPH_HTUI_FEAT);
    assert!(!snapshot.graph.is_override);
}

/// The project rung of four chains at once, driven through `project.settings` — which no
/// writer on the seam can reach, because `set_setting`'s `SettingKey` is a closed enum and
/// `update_project` never touches the column (blueprint F-F).
#[tokio::test]
async fn the_project_rung_answers_when_the_phase_does_not() {
    let store = store_with_settings(json!({
        "default_isolation": "copy",
        "token_budget": 42,
        "step_deadline_seconds": 600,
        "judge_agent_id": ids::AGENT_AGY,
        "per_token_cap_run": 7,
        "per_token_cap_batch": 9,
    }));
    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("the seeded feature graph resolves")
        .snapshot;
    let prd = &snapshot.phases[0];

    assert_eq!(prd.isolation, Isolation::Copy);
    assert_eq!(prd.token_budget, Some(42));
    assert_eq!(prd.deadline_seconds, Some(600));
    let judge = prd.judge.as_ref().expect("the project names a judge");
    assert_eq!(judge.agent_id, ids::AGENT_AGY);
    assert_eq!(judge.agent_name, "agy");
    assert_eq!(judge.model, None, "the project rung carries no model");
    assert_eq!(
        judge.template,
        Some(SnapshotTemplate {
            name: "judge".to_owned(),
            version: 1
        }),
        "the seeded `judge` template is pinned at resolution (plan D53)"
    );
    assert_eq!(snapshot.settings.default_isolation, Isolation::Copy);
    assert_eq!(snapshot.settings.per_token_cap_run, Some(7));
    assert_eq!(snapshot.settings.per_token_cap_batch, Some(9));
    assert_ne!(
        snapshot.topology, FEATURE_TOPOLOGY_V2,
        "a resolved value moving is a different topology, which is the point of the digest"
    );
}

/// MOD-141 M2 D3: a phase's own `deadline_seconds` answers before the project's; a phase
/// that carries none still reads the project rung.
#[tokio::test]
async fn the_phase_deadline_answers_before_the_project() {
    let store = store_with_settings(json!({ "step_deadline_seconds": 600 }));
    replace_feature(&store, |body| {
        let prd = body
            .nodes
            .iter_mut()
            .find(|node| node.phase.name == "prd")
            .expect("the feature graph has a prd phase");
        prd.phase.deadline_seconds = Some(90);
    })
    .await;
    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("the edited feature graph resolves")
        .snapshot;

    assert_eq!(snapshot.phases[0].name, "prd");
    assert_eq!(
        snapshot.phases[0].deadline_seconds,
        Some(90),
        "the phase rung answers first"
    );
    for phase in &snapshot.phases[1..] {
        assert_eq!(
            phase.deadline_seconds,
            Some(600),
            "`{}` carries no deadline, so the project rung answers",
            phase.name
        );
    }
}

/// MOD-141 M2 D3: a phase's own judge answers with its own `judge_model`, before the
/// project's judge; a phase that names none falls through to the project's, with no model.
#[tokio::test]
async fn a_phase_judge_carries_its_model_and_beats_the_project_judge() {
    let store = store_with_settings(json!({ "judge_agent_id": ids::AGENT_AGY }));
    replace_feature(&store, |body| {
        let implement = body
            .nodes
            .iter_mut()
            .find(|node| node.phase.name == "implement")
            .expect("the feature graph has an implement phase");
        implement.phase.judge_agent_id = Some(ids::AGENT_CLAUDE);
        implement.phase.judge_model = Some("opus".to_owned());
    })
    .await;
    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("the edited feature graph resolves")
        .snapshot;
    let judge_of = |name: &str| {
        snapshot
            .phases
            .iter()
            .find(|phase| phase.name == name)
            .unwrap_or_else(|| panic!("the snapshot has a `{name}` phase"))
            .judge
            .clone()
    };

    let implement = judge_of("implement").expect("implement names its own judge");
    assert_eq!(implement.agent_id, ids::AGENT_CLAUDE);
    assert_eq!(implement.agent_name, "claude");
    assert_eq!(
        implement.model.as_deref(),
        Some("opus"),
        "the phase's judge carries the phase's model"
    );
    assert_eq!(
        implement.template,
        Some(SnapshotTemplate {
            name: "judge".to_owned(),
            version: 1
        }),
        "the seeded `judge` template is pinned whichever rung names the judge"
    );

    let prd = judge_of("prd").expect("prd falls through to the project's judge");
    assert_eq!(prd.agent_id, ids::AGENT_AGY);
    assert_eq!(prd.agent_name, "agy");
    assert_eq!(prd.model, None, "the project rung carries no model");
}

/// MOD-141 M2 D3: the seeded phases carry no deadline and no judge, so the phase rung is
/// silent and resolve answers exactly as before: the same digest, two hours, no judge.
#[tokio::test]
async fn null_phase_columns_resolve_as_before() {
    let store = MemStore::demo();
    let stored = store
        .phases(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("MemStore never fails a read");
    assert!(
        stored.iter().all(|phase| phase.deadline_seconds.is_none()
            && phase.judge_agent_id.is_none()
            && phase.judge_model.is_none()),
        "every seeded phase leaves the three columns NULL"
    );

    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("the seeded feature graph resolves")
        .snapshot;
    assert_eq!(snapshot.v, 2, "{TOPOLOGY_MOVED}");
    assert_eq!(snapshot.topology, FEATURE_TOPOLOGY_V2, "{TOPOLOGY_MOVED}");
    for phase in &snapshot.phases {
        assert_eq!(
            phase.deadline_seconds,
            Some(7200),
            "`{}`: the built-in two hours",
            phase.name
        );
        assert_eq!(phase.judge, None, "`{}`: human selection", phase.name);
    }
}

/// An unrelated malformed key must not erase the caps: the lenient `ProjectSettings` decode
/// defaults the whole struct, so the caps are read on their own (CLEAN-9 T2).
#[tokio::test]
async fn an_unrelated_bad_key_keeps_the_caps() {
    let store = store_with_settings(json!({
        "copy_exclude": 5,
        "per_token_cap_run": 700,
        "per_token_cap_batch": 900,
    }));
    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("a bad non-cap key does not refuse the resolve")
        .snapshot;

    assert_eq!(snapshot.settings.per_token_cap_run, Some(700));
    assert_eq!(snapshot.settings.per_token_cap_batch, Some(900));
}

/// A malformed cap refuses the resolve, naming the project and the key.
#[tokio::test]
async fn a_bad_cap_key_refuses_the_resolve() {
    let store = store_with_settings(json!({ "per_token_cap_run": "x" }));
    let error = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect_err("a cap that is not an integer is refused");

    assert!(
        matches!(
            &error,
            ResolveError::ProjectCaps { cause, .. } if cause.key == "per_token_cap_run"
        ),
        "{error}"
    );
}

/// The `app_setting` rung, and the "positive or the rung is silent" rule the prompt settings
/// resolver already applies to the same table.
#[tokio::test]
async fn the_app_rung_answers_when_the_project_does_not() {
    let store = store_with_settings(json!({}));
    let item = feat_1(&store).await;
    let app: BTreeMap<String, Value> = [
        ("token_budget".to_owned(), json!(9_000)),
        ("step_deadline_seconds".to_owned(), json!(300)),
        ("max_fan_out".to_owned(), json!(2)),
        // Four, not less: `feature` plans one agent per phase, and D63 refuses a run that
        // plans more agents than this cap.
        ("max_agents_per_run".to_owned(), json!(4)),
    ]
    .into_iter()
    .collect();
    let snapshot = resolve(
        &store,
        &TestSource::claude(&store),
        &item,
        RunMode::Auto,
        &app,
        None,
        ids::BOX,
        None,
    )
    .await
    .expect("the seeded feature graph resolves")
    .snapshot;

    assert_eq!(snapshot.phases[0].token_budget, Some(9_000));
    assert_eq!(snapshot.phases[0].deadline_seconds, Some(300));
    assert_eq!(snapshot.settings.max_fan_out, 2);
    assert_eq!(snapshot.settings.max_agents_per_run, 4);
    assert_eq!(snapshot.mode, RunMode::Auto);

    let silent: BTreeMap<String, Value> = [
        ("token_budget".to_owned(), json!(0)),
        ("step_deadline_seconds".to_owned(), json!("600")),
        ("max_fan_out".to_owned(), json!(-1)),
    ]
    .into_iter()
    .collect();
    let snapshot = resolve(
        &store,
        &TestSource::claude(&store),
        &item,
        RunMode::Manual,
        &silent,
        None,
        ids::BOX,
        None,
    )
    .await
    .expect("the seeded feature graph resolves")
    .snapshot;
    assert_eq!(snapshot.phases[0].token_budget, None);
    assert_eq!(snapshot.phases[0].deadline_seconds, Some(7200));
    assert_eq!(snapshot.settings.max_fan_out, 4);
}

/// Rung 2 of the candidate chain: `project.settings.default_agent_id` with the agent's own
/// `default_model`.
#[tokio::test]
async fn the_project_default_agent_is_the_second_candidate_rung() {
    let store = store_with_settings(json!({ "default_agent_id": ids::AGENT_AGY }));
    let snapshot = resolve_feat(&store, &TestSource::barren(&store))
        .await
        .expect("the project default answers")
        .snapshot;
    let candidates = &snapshot.phases[0].candidates;
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].agent_id, ids::AGENT_AGY);
    assert_eq!(candidates[0].agent_name, "agy");
    assert_eq!(candidates[0].model, "gemini-3.7-flash-high");
}

/// An `agent_box` row on the fixture box for `agent`, never probed and never latched.
fn box_row(agent: AgentId, enabled: bool) -> AgentBox {
    AgentBox {
        agent_id: agent,
        box_id: ids::BOX,
        enabled,
        version: None,
        path: None,
        probed_at: None,
        quota: None,
        quota_at: None,
        updated_at: htui_agent::conformance::epoch(),
        probe: None,
    }
}

/// Plan D62: rung 3 is "exactly one `agent` with `enabled` whose `agent_box` on this box is
/// `enabled`", modelled on the agent's `default_model`. A disabled box row is not a second
/// enabled agent, so it does not spoil the rung.
#[tokio::test]
async fn rung_three_is_the_single_enabled_agent_on_this_box() {
    let store = MemStore::demo();
    store
        .upsert_agent_box(&box_row(ids::AGENT_AGY, true))
        .await
        .expect("the fixture box takes a row");
    store
        .upsert_agent_box(&box_row(ids::AGENT_CLAUDE, false))
        .await
        .expect("the fixture box takes a row");

    let snapshot = resolve_feat(&store, &TestSource::barren(&store))
        .await
        .expect("rung 3 answers where rungs 1 and 2 are silent")
        .snapshot;
    let candidates = &snapshot.phases[0].candidates;
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].agent_id, ids::AGENT_AGY);
    assert_eq!(candidates[0].agent_name, "agy");
    assert_eq!(candidates[0].model, "gemini-3.7-flash-high");
}

/// Two enabled agents on the box are not "the single" one: rung 3 guesses nothing and the chain
/// falls through to rung 4's named refusal.
#[tokio::test]
async fn two_enabled_agents_are_not_a_rung_three() {
    let store = MemStore::demo();
    for agent in [ids::AGENT_AGY, ids::AGENT_CLAUDE] {
        store
            .upsert_agent_box(&box_row(agent, true))
            .await
            .expect("the fixture box takes a row");
    }
    let error = resolve_feat(&store, &TestSource::barren(&store))
        .await
        .expect_err("two enabled agents on the box are ambiguous");
    assert_eq!(
        error,
        ResolveError::NoCandidate {
            phase: "prd".to_owned()
        }
    );

    // Rung 2 still wins over rung 3: a project default is asked for before the box is.
    let store = store_with_settings(json!({ "default_agent_id": ids::AGENT_CLAUDE }));
    store
        .upsert_agent_box(&box_row(ids::AGENT_AGY, true))
        .await
        .expect("the fixture box takes a row");
    let error = resolve_feat(&store, &TestSource::barren(&store))
        .await
        .expect_err("rung 2 names `claude`, which has no model; rung 3 is not consulted");
    assert_eq!(
        error,
        ResolveError::NoCandidate {
            phase: "prd".to_owned()
        }
    );
}

/// Rung 4: refuse, by name. A phase that resolved to no candidate and said nothing would make
/// the engine refuse every run for a reason the operator could not read.
#[tokio::test]
async fn no_candidate_is_a_named_refusal() {
    let store = MemStore::demo();
    let error = resolve_feat(&store, &TestSource::barren(&store))
        .await
        .expect_err("the demo fixture answers no rung");
    assert_eq!(
        error,
        ResolveError::NoCandidate {
            phase: "prd".to_owned()
        }
    );

    // `claude`'s seed row carries neither a `default_model` nor any `models`, so the project
    // rung cannot name a model and falls through to the same refusal rather than handing the
    // driver an empty string.
    let store = store_with_settings(json!({ "default_agent_id": ids::AGENT_CLAUDE }));
    let error = resolve_feat(&store, &TestSource::barren(&store))
        .await
        .expect_err("a candidate with no model is not a candidate");
    assert_eq!(
        error,
        ResolveError::NoCandidate {
            phase: "prd".to_owned()
        }
    );
}

/// A phase naming a template the project does not hold cannot be resolved to a version, and a
/// snapshot with an unresolvable template is a run that fails at stage 3.
#[tokio::test]
async fn a_missing_template_is_refused() {
    let store = store_with(|data| {
        for phase in &mut data.phases {
            if phase.graph_id == ids::GRAPH_HTUI_FEAT && phase.name == "plan" {
                phase.template_name = "nothing-seeds-this".to_owned();
            }
        }
    });
    let error = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect_err("the template is not in the project");
    assert_eq!(
        error,
        ResolveError::NoTemplate {
            phase: "plan".to_owned(),
            name: "nothing-seeds-this".to_owned(),
            project: ids::PROJECT_HTUI,
        }
    );
}

/// `local` isolation is the maintainer's own working tree, so two candidates in it would write
/// over each other (ANA-2 §4.6).
#[tokio::test]
async fn local_with_fan_out_is_refused() {
    let store = store_with(|data| {
        for phase in &mut data.phases {
            if phase.graph_id == ids::GRAPH_HTUI_FEAT && phase.name == "implement" {
                phase.isolation = Some(Isolation::Local);
                phase.fan_out = 3;
                // MOD-138 T4: resolve validates the row (`ck_phase_split_fan_out`).
                phase.split = Split::Compete;
            }
        }
    });
    let error = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect_err("`local` cannot fan out");
    assert_eq!(
        error,
        ResolveError::LocalFanOut {
            phase: "implement".to_owned(),
            fan_out: 3,
        }
    );

    // `local` at `fan_out = 1` is the ordinary case and resolves.
    let store = store_with(|data| {
        for phase in &mut data.phases {
            if phase.graph_id == ids::GRAPH_HTUI_FEAT && phase.name == "implement" {
                phase.isolation = Some(Isolation::Local);
            }
        }
    });
    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("one local step is fine")
        .snapshot;
    assert_eq!(snapshot.phases[2].isolation, Isolation::Local);
}
