//! What reaches a step's session spec: its trees, its persona and the opening's cwd.

use super::*;

/// Plan D28 through the seam that carries it: a tree outside the session's `cwd` reaches the
/// driver as `SessionSpec.extra_dirs`, which milestone 2 hard-coded empty.
///
/// The spy refuses to start *after* recording, which is the cheapest way to read a spec out of
/// a walk: the session never opens, so nothing downstream of stage 4 can rewrite what it saw.
#[tokio::test]
async fn a_tree_outside_the_cwd_reaches_the_session_as_an_extra_dir() {
    let orch = FakeOrchestrator::demo();
    orch.store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
        .await
        .expect("the seeded run is queued and cancellable");
    let elsewhere = std::path::PathBuf::from("/elsewhere/docs");
    orch.isolator.script_extra_dirs(vec![elsewhere.clone()]);

    let seen = spied_start(&orch).await;
    assert_eq!(seen.0.extra_dirs, vec![elsewhere]);
}

/// The agent row's own policy in the spec tests: one rule of its own, so "the agent's rules
/// follow" has something to follow.
fn agent_policy() -> htui_agent::driver::PermissionPolicy {
    htui_agent::driver::PermissionPolicy {
        default: htui_agent::driver::PermissionDefault::Ask,
        rules: vec![htui_agent::driver::PermissionRule {
            matcher: htui_agent::driver::PermissionMatch {
                tool_name: Some("Bash".to_owned()),
                ..htui_agent::driver::PermissionMatch::default()
            },
            answer: htui_agent::event::PermissionOptionKind::RejectOnce,
            reason: "the agent's own rule".to_owned(),
        }],
        remembered: Vec::new(),
    }
}

/// MOD-26 D10, D12, I-1: a `reviewer`-bound step's session is narrowed — its three denied
/// kinds on the exposure, their reject rules ahead of the agent's own — and its prompt opens
/// with the persona frame (D13).
#[tokio::test]
async fn a_persona_narrows_the_session_spec() {
    use htui_agent::event::{PermissionOptionKind, ToolKind};

    let orch = FakeOrchestrator::demo();
    orch.store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
        .await
        .expect("the seeded run is queued and cancellable");
    let policy = agent_policy();
    orch.set_policy(ids::AGENT_CLAUDE, policy.clone());
    bind_persona(&orch, ids::HTUI_FEAT_3, "prd", ids::PERSONA_REVIEWER).await;

    let (spec, prompt) = spied_start(&orch).await;

    assert_eq!(
        spec.tools.deny_kinds,
        [ToolKind::Edit, ToolKind::Delete, ToolKind::Move]
    );
    assert!(spec.tools.allow.is_empty(), "{:?}", spec.tools.allow);
    assert_eq!(
        spec.permission
            .rules
            .iter()
            .take(3)
            .map(|rule| (
                rule.matcher.tool_kind.as_deref(),
                rule.answer,
                rule.reason.as_str()
            ))
            .collect::<Vec<_>>(),
        [
            (
                Some("edit"),
                PermissionOptionKind::RejectOnce,
                "persona reviewer denies edit"
            ),
            (
                Some("delete"),
                PermissionOptionKind::RejectOnce,
                "persona reviewer denies delete"
            ),
            (
                Some("move"),
                PermissionOptionKind::RejectOnce,
                "persona reviewer denies move"
            ),
        ],
        "the persona's kind rejects come first"
    );
    assert_eq!(
        spec.permission.rules.get(3..),
        Some(policy.rules.as_slice()),
        "the agent's own rules follow"
    );
    assert!(
        prompt.starts_with("<section name=\"persona\" persona=\"reviewer\">\n"),
        "the prompt opens with the persona frame:\n{prompt}"
    );
}

/// MOD-26 I-7: a persona-less step's session is exactly today's — the default exposure and
/// the agent's own policy, untouched — and its prompt carries no frame.
#[tokio::test]
async fn a_persona_less_step_spec_is_unchanged() {
    let orch = FakeOrchestrator::demo();
    orch.store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
        .await
        .expect("the seeded run is queued and cancellable");
    let policy = agent_policy();
    orch.set_policy(ids::AGENT_CLAUDE, policy.clone());

    let (spec, prompt) = spied_start(&orch).await;

    assert_eq!(spec.tools, htui_agent::driver::ToolExposure::default());
    assert_eq!(spec.permission, policy);
    assert!(!prompt.contains("name=\"persona\""), "{prompt}");
}

/// MOD-26 D12, I-1 at `run_candidate`: every candidate of a `reviewer`-bound fan-out group
/// opens a narrowed session — the group's frozen persona reaches each candidate's
/// `drive_once`, not only the single-step `session` path's — and each prompt opens with the
/// frame.
#[tokio::test]
async fn a_persona_narrows_every_fanout_candidate_s_session() {
    use htui_agent::event::ToolKind;

    // MOD-11 R1 C: hosted, as only a hosted engine offers `command_run`.
    let harness = Harness {
        orch: FakeOrchestrator::demo()
            .with_tool_host(std::sync::Arc::new(crate::fake::FakeToolHost::default())),
    };
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.fan_out = 2;
            }
        })
        .await;
    let orch = &harness.orch;
    let policy = agent_policy();
    orch.set_policy(ids::AGENT_CLAUDE, policy.clone());
    bind_persona(orch, ids::HTUI_FEAT_3, "prd", ids::PERSONA_REVIEWER).await;

    let seen = SpySlot::default();
    let graphs = orch.graphs();
    let spy = seen.clone();
    let driver = move |_candidate: &SnapshotCandidate,
                       _key: &SessionKey<'_>|
          -> Box<dyn htui_agent::driver::AgentDriver> {
        Box::new(SpecSpy { seen: spy.clone() })
    };
    let scrubber = crate::secrets::RunSecrets::new(orch.secret_source());
    let engine = super::super::Engine::new(
        super::super::fake_parts(orch, &graphs, &driver, &scrubber)
            .await
            .expect("the fixture holds a box"),
    );
    let outcome = Box::pin(engine.dispatch(Command::StartRun {
        item: ids::HTUI_FEAT_3,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    }))
    .await
    .expect("a candidate the spy refuses fails on its own; the group settles");
    assert!(
        matches!(outcome, CommandOutcome::Started { .. }),
        "{outcome:?}"
    );

    let seen = seen.lock().expect("no panic holds the spy's lock").clone();
    assert_eq!(seen.len(), 2, "both candidates reached stage 4");
    // MOD-11 D16, D17: a `fan_out_only` phase fanned out to two exposes `command_run`, so the
    // R-MCP-4 denials open each candidate's policy, ahead of the persona's.
    let denials = htui_core::model::kind::HEAVY_COMMAND_PREFIXES.len();
    for (index, (spec, prompt)) in seen.iter().enumerate() {
        assert_eq!(
            spec.tools.deny_kinds,
            [ToolKind::Edit, ToolKind::Delete, ToolKind::Move],
            "candidate {index}'s exposure is narrowed"
        );
        assert!(spec.tools.allow.is_empty(), "{:?}", spec.tools.allow);
        assert!(spec.tools.command_run, "candidate {index} is exposed");
        assert!(
            spec.permission.rules[..denials]
                .iter()
                .all(|rule| rule.reason.ends_with("(R-MCP-4)")),
            "candidate {index}: the denials come first"
        );
        assert_eq!(
            spec.permission
                .rules
                .iter()
                .skip(denials)
                .take(3)
                .map(|rule| rule.reason.as_str())
                .collect::<Vec<_>>(),
            [
                "persona reviewer denies edit",
                "persona reviewer denies delete",
                "persona reviewer denies move",
            ],
            "candidate {index}: the persona's kind rejects follow the denials"
        );
        assert_eq!(
            spec.permission.rules.get(denials + 3..),
            Some(policy.rules.as_slice()),
            "candidate {index}: the agent's own rules follow"
        );
        assert!(
            prompt.starts_with("<section name=\"persona\" persona=\"reviewer\">\n"),
            "candidate {index}'s prompt opens with the persona frame:\n{prompt}"
        );
    }
}

/// MOD-4 plan D163 (ANA-2 `:1208-1213`): the promoted step's chat opens in the step's own
/// trees — the primary repo's as `cwd`, wherever it sits in the scope, and every other one as
/// an extra directory.
#[tokio::test]
async fn the_opening_uses_the_step_s_own_trees_as_cwd() {
    let harness = Harness::new().await;
    let primary = harness.add_primary_repo().await;
    let docs = RepoId::new();
    harness
        .orch
        .store
        .create_repo(NewRepo {
            id: docs,
            project_id: ids::PROJECT_HTUI,
            name: "docs".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: false,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the demo project has no `docs` repo yet");
    harness.free_feat_3().await;
    let CommandOutcome::Started { run, .. } = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: Some(vec![docs, primary]),
            workspace: None,
            on: None,
        })
        .await
        .expect("an explicit scope of the project's repos")
    else {
        panic!("`StartRun` answers `Started`");
    };
    let prd = harness.orch.steps(run).await.remove(0);
    let trees = harness
        .orch
        .store
        .step_trees(prd.id)
        .await
        .expect("MemStore never fails a read");
    let path_of = |repo: RepoId| {
        std::path::PathBuf::from(
            &trees
                .iter()
                .find(|tree| tree.repo_id == repo)
                .expect("stage 2 recorded a tree per repo of the scope")
                .path,
        )
    };

    let CommandOutcome::Promoted { opening, .. } = harness
        .dispatch(Command::PromoteStep {
            run,
            step: prd.id,
            chat_open: false,
        })
        .await
        .expect("a parked step")
    else {
        panic!("`PromoteStep` answers `Promoted`");
    };
    assert_eq!(
        opening.cwd,
        path_of(primary),
        "the primary repo's tree, though it is second in the scope"
    );
    assert_eq!(opening.extra_dirs, vec![path_of(docs)]);
}
