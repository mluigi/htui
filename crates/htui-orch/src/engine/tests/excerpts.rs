//! Phase prompt excerpts read from the step tree, and the handoff opening.

use super::*;

/// The `htui` / `run_step_tree` root record, unscanned-truncation false.
fn step_tree_root() -> htui_core::prompt::excerpt::RootRecord {
    htui_core::prompt::excerpt::RootRecord {
        repo: "htui".to_owned(),
        source: htui_core::prompt::excerpt::RootSource::RunStepTree,
        scan_truncated: false,
    }
}

/// MOD-7 milestone 4 (plan D107, D125): stage 3 reads the step's own tree, and the touched
/// file reaches the prompt and its audit.
#[tokio::test]
async fn a_phase_prompt_reads_excerpts_from_the_step_tree() {
    use htui_core::prompt::excerpt::ExcerptReason;

    let harness = Harness::new().await;
    let dir = tempfile::tempdir().expect("a throwaway root");
    let (_, row, snapshot, prd) =
        excerpt_prologue(&harness, dir.path(), "pub fn marker() {}\n").await;
    harness_engine!(harness.orch, engine);

    let prompt = engine
        .assemble_prompt(
            &row,
            &snapshot,
            &prd,
            &snapshot.phases[0],
            ids::HTUI_FEAT_3,
            None,
            false,
            None,
        )
        .await
        .expect("no store fault")
        .expect("the `prd` prompt assembles");

    assert!(
        prompt.text.contains("<file path=\"htui:src/lib.rs\""),
        "{}",
        prompt.text
    );
    assert_eq!(prompt.trim.excerpts.roots, vec![step_tree_root()]);
    assert!(
        prompt
            .trim
            .excerpts
            .files
            .iter()
            .any(|file| file.path == "src/lib.rs" && file.reason == ExcerptReason::TouchedPath),
        "{:?}",
        prompt.trim.excerpts.files
    );
}

/// Plan D109: a template that does not place `{{excerpts}}` reads nothing, and says so.
#[tokio::test]
async fn a_template_without_excerpts_runs_no_pass() {
    let harness = Harness::new().await;
    let dir = tempfile::tempdir().expect("a throwaway root");
    let (_, row, snapshot, prd) =
        excerpt_prologue(&harness, dir.path(), "pub fn marker() {}\n").await;
    harness_engine!(harness.orch, engine);
    let mut spec = engine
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
    spec.body = htui_core::prompt::body_of("verdict")
        .expect("`verdict` is a default body")
        .to_owned();

    engine
        .with_excerpts(&row, &prd, ids::HTUI_FEAT_3, &mut spec)
        .await
        .expect("no store fault");

    assert!(spec.excerpts.files.is_empty());
    assert_eq!(spec.excerpts.audit.considered, 0);
    assert_eq!(spec.excerpts.audit.roots, vec![step_tree_root()]);
    assert!(
        spec.excerpts
            .notes
            .iter()
            .any(|note| note.contains("places no {{excerpts}}; nothing was read")),
        "{:?}",
        spec.excerpts.notes
    );
}

/// Plan OQ-30, D119: a file the scrubber refuses is dropped with a note, and the prompt is
/// still sent rather than refused.
#[tokio::test]
async fn a_scrubber_refused_excerpt_is_dropped_with_a_note() {
    let harness = Harness::new().await;
    let dir = tempfile::tempdir().expect("a throwaway root");
    let (_, row, snapshot, prd) = excerpt_prologue(
        &harness,
        dir.path(),
        "// -----BEGIN RSA PRIVATE KEY-----\npub fn marker() {}\n",
    )
    .await;
    harness_engine!(harness.orch, engine);

    let prompt = engine
        .assemble_prompt(
            &row,
            &snapshot,
            &prd,
            &snapshot.phases[0],
            ids::HTUI_FEAT_3,
            None,
            false,
            None,
        )
        .await
        .expect("no store fault")
        .expect("a refused excerpt is dropped, not the prompt");

    assert!(!prompt.text.contains("<file path="), "{}", prompt.text);
    assert!(
        prompt.trim.notes.contains(
            &"excerpt: `htui:src/lib.rs` dropped; the scrubber refused it (rule \
                  `private_key_pem`)"
                .to_owned()
        ),
        "{:?}",
        prompt.trim.notes
    );
    assert_eq!(prompt.trim.excerpts.selected, 1);
    assert!(prompt.trim.excerpts.files.is_empty());
}

/// Plan D119 and the overlap rule (blueprint P-3, D133): a bare glob names the primary repo
/// only, so a non-primary repo's file is never selected **as touched**. Tier 5 may still pick
/// the file. Since MOD-106 a project with live repos always has a primary, so the case plants
/// one (`docs`) outside the run's scope instead of leaving the project without one.
#[tokio::test]
async fn a_bare_glob_matches_no_repo_but_the_primary() {
    use htui_core::prompt::excerpt::{ExcerptReason, RootSource};

    let harness = Harness::new().await;
    let dir = tempfile::tempdir().expect("a throwaway root");
    harness.add_primary_repo_named("docs").await;
    let repo = RepoId::new();
    harness
        .orch
        .store
        .create_repo(NewRepo {
            id: repo,
            project_id: ids::PROJECT_HTUI,
            name: "htui".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: false,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("a second, non-primary repo");
    write_tree(dir.path(), repo, "src/lib.rs", "pub fn marker() {}\n");
    harness.orch.isolator.root_trees_at(dir.path());
    touch_feat_3(&harness, &["src/lib.rs"]).await;
    harness.free_feat_3().await;
    let CommandOutcome::Started { run, .. } = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: Some(vec![repo]),
            workspace: None,
            on: None,
        })
        .await
        .expect("an explicit scope of the project's repo")
    else {
        panic!("`StartRun` answers `Started`");
    };
    let row = harness.orch.run(run).await;
    let snapshot = snapshot_of(&harness, run).await;
    let prd = harness.orch.steps(run).await.remove(0);
    harness_engine!(harness.orch, engine);

    let prompt = engine
        .assemble_prompt(
            &row,
            &snapshot,
            &prd,
            &snapshot.phases[0],
            ids::HTUI_FEAT_3,
            None,
            false,
            None,
        )
        .await
        .expect("no store fault")
        .expect("the `prd` prompt assembles");

    assert!(
        !prompt
            .trim
            .excerpts
            .files
            .iter()
            .any(|file| file.reason == ExcerptReason::TouchedPath),
        "{:?}",
        prompt.trim.excerpts.files
    );
    assert_eq!(
        prompt.trim.excerpts.roots[0].source,
        RootSource::RunStepTree
    );
    assert_eq!(
        prompt.trim.excerpts.considered, 1,
        "the tree was listed: {:?}",
        prompt.trim.notes
    );
    assert!(
        !prompt
            .trim
            .notes
            .iter()
            .any(|note| note.contains("could not be listed")),
        "{:?}",
        prompt.trim.notes
    );
}

/// Plan D108 (blueprint P-4): a step with no `run_step_tree` row, which is a fan-out group
/// before its candidates exist, reads this box's `repo_box_path` checkout and says so.
#[tokio::test]
async fn a_step_without_trees_reads_repo_box_path_with_a_note() {
    use htui_core::prompt::excerpt::RootSource;

    let harness = Harness::new().await;
    let dir = tempfile::tempdir().expect("a throwaway root");
    let repo = harness.add_primary_repo().await;
    let checkout = dir.path().join("checkout");
    std::fs::create_dir_all(checkout.join("src")).expect("mkdir");
    std::fs::write(checkout.join("src/lib.rs"), "pub fn marker() {}\n").expect("write");
    harness
        .orch
        .store
        .upsert_repo_box_path(&htui_core::model::RepoBoxPath {
            repo_id: repo,
            box_id: harness.orch.box_id(),
            local_path: checkout.to_string_lossy().into_owned(),
            updated_at: harness.orch.clock.now(),
        })
        .await
        .expect("the repo and the box both have rows");
    touch_feat_3(&harness, &["src/lib.rs"]).await;
    let (row, snapshot, prd) = skills_prologue(&harness).await;
    let group = htui_core::model::RunStep {
        id: StepId::new(),
        ..prd.clone()
    };
    assert!(
        harness
            .orch
            .store
            .step_trees(group.id)
            .await
            .expect("MemStore never fails a read")
            .is_empty(),
        "an unknown step has no tree rows"
    );
    harness_engine!(harness.orch, engine);
    let mut spec = engine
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

    engine
        .with_excerpts(&row, &group, ids::HTUI_FEAT_3, &mut spec)
        .await
        .expect("no store fault");

    assert_eq!(spec.excerpts.audit.roots[0].source, RootSource::RepoBoxPath);
    assert!(
        spec.excerpts
            .files
            .iter()
            .any(|file| file.repo == "htui" && file.path == "src/lib.rs"),
        "{:?}",
        spec.excerpts.files
    );
    assert!(
        spec.excerpts.notes.contains(
            &"excerpt: no run_step_tree row yet for this step; roots read from repo_box_path"
                .to_owned()
        ),
        "{:?}",
        spec.excerpts.notes
    );
}

/// MOD-44 R1 O-M4: a placed run whose `repo_scope` holds more distinct-commit repos than
/// `KEPT_SNAPSHOTS` keeps every snapshot handle alive from `excerpt_roots_of` through
/// `step_pass` so the 1st repo's snapshot is not deleted before excerpts read it, and prunes
/// back down to `KEPT_SNAPSHOTS` once `with_excerpts` drops the holds.
#[tokio::test]
async fn a_placed_run_with_more_repos_than_kept_snapshots_reads_all_excerpts() {
    use std::sync::Arc;

    use htui_agent::target_channel::{STAND_IN_MARKER, StandInChannel, TargetChannel};
    use htui_core::model::{EventKind, TargetKind};

    use crate::fake::{FakeIsolator, FakeTargets, FakeVerifier};
    use crate::isolate::git::SCRUBBED_ENV;
    use crate::target::ops::RunPlace;
    use crate::target::snapshot::{ChannelSnapshots, KEPT_SNAPSHOTS, snapshots_dir};

    let Some(_git) = crate::skip_without_git!() else {
        return;
    };

    let dir = tempfile::tempdir().expect("a throwaway root");
    let base = std::fs::canonicalize(dir.path()).expect("canonical tempdir");
    let home = base.join("target-home");
    let scratch = base.join("scratch");
    let oracle_home = base.join("oracle-home");
    for path in [&home, &scratch, &oracle_home] {
        std::fs::create_dir_all(path).expect("create test dir");
    }

    let mut harness = Harness::new().await;
    harness.free_feat_3().await;
    let (_, target) = harness.orch.driven().await;
    let project = harness.orch.item(ids::HTUI_FEAT_3).await.project_id;
    let project_row = harness
        .orch
        .store
        .project(project)
        .await
        .expect("MemStore never fails a read")
        .expect("project exists");
    let set = harness
        .orch
        .store
        .set_project_target(project, project_row.updated_at, Some(target))
        .await
        .expect("MemStore accepts target");
    assert!(matches!(set, CasOutcome::Applied(_)), "{set:?}");

    let mut repos = Vec::new();
    let mut touched = Vec::new();
    let count = KEPT_SNAPSHOTS + 1;
    let run_git = |repo_dir: &std::path::Path, args: &[&str]| {
        let mut cmd = std::process::Command::new("git");
        cmd.arg("-C").arg(repo_dir).args(args);
        for key in SCRUBBED_ENV {
            cmd.env_remove(key);
        }
        let out = cmd
            .env_remove(STAND_IN_MARKER)
            .env("HOME", &oracle_home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("git runs");
        assert!(out.status.success(), "git {args:?}: {out:?}");
    };

    for idx in 0..count {
        let repo = RepoId::new();
        let name = format!("r{idx}");
        harness
            .orch
            .store
            .create_repo(NewRepo {
                id: repo,
                project_id: project,
                name: name.clone(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
                is_primary: idx == 0,
                vcs: htui_core::model::Vcs::Git,
            })
            .await
            .expect("create repo");
        let file = format!("src/r{idx}.rs");
        let repo_dir = home.join(repo.to_string());
        let file_path = repo_dir.join(&file);
        std::fs::create_dir_all(file_path.parent().expect("parent")).expect("mkdir");
        run_git(&repo_dir, &["init", "--quiet"]);
        std::fs::write(&file_path, format!("pub fn marker_{idx}() {{}}\n")).expect("write");
        run_git(&repo_dir, &["add", "--", &file]);
        run_git(
            &repo_dir,
            &[
                "-c",
                "user.name=Agent",
                "-c",
                "user.email=agent@localhost",
                "commit",
                "--quiet",
                "--no-verify",
                "-m",
                &format!("commit {idx}"),
            ],
        );
        repos.push(repo);
        touched.push(format!("{name}:{file}"));
    }
    let touched_refs: Vec<&str> = touched.iter().map(String::as_str).collect();
    touch_feat_3(&harness, &touched_refs).await;

    let run = {
        let graphs = harness.orch.graphs();
        let driver =
            |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| harness.orch.driver_for_key(key);
        let scrubber = crate::secrets::RunSecrets::new(harness.orch.secret_source());
        let engine = super::super::Engine::new(
            super::super::fake_parts(&harness.orch, &graphs, &driver, &scrubber)
                .await
                .expect("fake parts"),
        )
        .with_runnable_kinds(TargetKind::ALL);
        Box::pin(engine.enqueue(ids::HTUI_FEAT_3, RunMode::Manual, Some(repos), None))
            .await
            .expect("driven run enqueued")
    };

    let isolator = FakeIsolator::new();
    isolator.root_trees_at(&home);
    let channel: Arc<dyn TargetChannel> = Arc::new(StandInChannel::new(&home));
    let snapshots = Arc::new(ChannelSnapshots::new(channel, run, home.clone(), &scratch));
    let place = RunPlace {
        isolator: Arc::new(isolator),
        verifier: Arc::new(FakeVerifier::new()),
        snapshots,
        session: None,
    };
    harness.orch.targets = Arc::new(FakeTargets::new().with_place(place));

    let outcome = crate::claim_fake(&harness.orch, run)
        .await
        .expect("driven run walks");
    let CommandOutcome::Started { rest, .. } = outcome else {
        panic!("expected Started, got {outcome:?}");
    };
    assert_eq!(rest.run, RunStatus::AwaitingApproval);

    let steps = harness.orch.steps(run).await;
    let prd = steps
        .iter()
        .find(|step| step.role == StepRole::Step && step.phase_name == "prd")
        .expect("prd step ran");
    let record = prd
        .trim_record
        .as_ref()
        .expect("prd recorded its prompt trim");
    let roots = record["excerpts"]["roots"]
        .as_array()
        .expect("excerpts roots");
    assert_eq!(roots.len(), count);
    for idx in 0..count {
        let expected_repo = format!("r{idx}");
        assert!(
            roots.iter().any(|root| {
                root["repo"].as_str() == Some(expected_repo.as_str())
                    && root["source"].as_str() == Some("run_step_tree")
            }),
            "repo {expected_repo} missing run_step_tree root: {roots:?}"
        );
    }
    assert_eq!(
        record["excerpts"]["considered"].as_u64(),
        Some(count as u64)
    );

    let prompt_text = harness
        .orch
        .store
        .step_events(prd.id)
        .await
        .expect("MemStore never fails a read")
        .expect("prd has a step log")
        .into_iter()
        .find(|event| event.seq == 0 && event.kind == EventKind::Prompt)
        .expect("prompt event opens the log")
        .payload["text"]
        .as_str()
        .expect("prompt text string")
        .to_owned();
    for idx in 0..count {
        let expected = format!("<file path=\"r{idx}:src/r{idx}.rs\"");
        assert!(
            prompt_text.contains(&expected),
            "missing {expected} from prompt excerpts:\n{prompt_text}"
        );
    }
    let notes = record["notes"].as_array().expect("notes array");
    assert!(
        !notes.iter().any(|note| {
            let text = note.as_str().unwrap_or_default();
            text.contains("could not be listed") || text.contains("could not be copied")
        }),
        "unexpected snapshot/listing error note: {notes:?}"
    );

    let retained: Vec<_> = std::fs::read_dir(snapshots_dir(&scratch, run))
        .expect("snapshots dir exists")
        .map(|entry| entry.expect("dir entry"))
        .collect();
    assert_eq!(
        retained.len(),
        KEPT_SNAPSHOTS,
        "older snapshot beyond KEPT_SNAPSHOTS evicted after step_pass finished"
    );
}

/// Plan D125 (blueprint H-8): `phase_spec` is also the handoff's builder, so it keeps
/// `no_excerpts`; the handoff opening reads no file, while the phase prompt of the same
/// fixture does.
#[tokio::test]
async fn a_handoff_spec_carries_no_excerpts_and_runs_no_pass() {
    use crate::graph::GraphSource as _;

    let harness = Harness::new().await;
    let dir = tempfile::tempdir().expect("a throwaway root");
    let (_, row, snapshot, prd) =
        excerpt_prologue(&harness, dir.path(), "pub fn marker() {}\n").await;
    harness_engine!(harness.orch, engine);
    let empty = super::super::no_excerpts(
        super::super::settings::resolve_excerpt_caps(&engine.parts.app).0,
    );

    // (1) The handoff's spec builder records the caps and nothing else.
    let spec = engine
        .phase_spec(
            &row,
            &snapshot,
            &prd,
            &snapshot.phases[0],
            ids::HTUI_FEAT_3,
            false,
            false,
        )
        .await
        .expect("the spec is built")
        .expect("not strict: no input is refused");
    assert_eq!(spec.excerpts, empty);

    // (2) `handoff_spec` keeps it through `..phase`.
    let template = harness
        .orch
        .graphs()
        .prompt_template(ids::PROJECT_HTUI, "handoff", None)
        .await
        .expect("the fake graph source never fails")
        .expect("the demo project has a `handoff` template");
    let handoff = crate::promote::handoff_spec(spec, &template, &[], &[], None, "why".to_owned());
    assert_eq!(handoff.excerpts, empty);

    // (4) The phase prompt of the same fixture does read the file.
    let prompt = engine
        .assemble_prompt(
            &row,
            &snapshot,
            &prd,
            &snapshot.phases[0],
            ids::HTUI_FEAT_3,
            None,
            false,
            None,
        )
        .await
        .expect("no store fault")
        .expect("the `prd` prompt assembles");
    assert!(
        prompt.text.contains("<file path=\"htui:src/lib.rs\""),
        "{}",
        prompt.text
    );

    // (3) The opening a promotion builds carries no file.
    let CommandOutcome::Promoted { opening, .. } = harness
        .dispatch(Command::PromoteStep {
            run: row.id,
            step: prd.id,
            chat_open: false,
        })
        .await
        .expect("a parked step")
    else {
        panic!("`PromoteStep` answers `Promoted`");
    };
    let (text, _) = opening.path.handoff().expect("the handoff is built");
    assert!(!text.contains("<file path="), "{text}");
}

/// MOD-37 M5 (R-48): a `Resume` opening carries, as its fallback, the very handoff text and
/// digest a `Handoff` opening of the same step builds, so the worker can open with it when the
/// resume fails, without asking the engine again.
#[tokio::test]
async fn a_resume_opening_carries_the_handoff_a_handoff_opening_would() {
    use crate::command::{HandoffText, OpeningPath};
    use crate::graph::GraphSource as _;

    let harness = Harness::new().await;
    let dir = tempfile::tempdir().expect("a throwaway root");
    let (_, row, _, prd) = excerpt_prologue(&harness, dir.path(), "pub fn marker() {}\n").await;
    assert_eq!(
        prd.agent_id,
        Some(ids::AGENT_CLAUDE),
        "the walk ran on the `claude` row"
    );
    let promote = async || {
        let CommandOutcome::Promoted { opening, .. } = harness
            .dispatch(Command::PromoteStep {
                run: row.id,
                step: prd.id,
                chat_open: false,
            })
            .await
            .expect("a parked step")
        else {
            panic!("`PromoteStep` answers `Promoted`");
        };
        opening.path
    };

    // The seed `claude` row says `acp.session.resume`, and the fake walk wrote a banner.
    let OpeningPath::Resume {
        fallback:
            Some(HandoffText {
                text: resumed_handoff,
                digest: resumed_digest,
            }),
        ..
    } = promote().await
    else {
        panic!("an ACP row with resume caps and a banner resumes");
    };

    // The same row with both restore routes off hands off.
    let mut agent = harness
        .orch
        .graphs()
        .agent(ids::AGENT_CLAUDE)
        .await
        .expect("the fake graph source never fails")
        .expect("the demo registry has the `claude` row");
    agent.settings["acp"]["session"] = serde_json::json!({ "load": false, "resume": false });
    htui_core::fixtures::edit_agent(&harness.orch.store, &agent)
        .await
        .expect("the row is rewritten");
    let OpeningPath::Handoff { text, digest } = promote().await else {
        panic!("a row whose caps say no resume hands off");
    };

    assert!(!text.is_empty() && !digest.is_empty());
    assert_eq!(
        (resumed_handoff, resumed_digest),
        (text, digest),
        "the fallback is the handoff the same promotion would have opened with"
    );
}

/// MOD-163 D18 (blueprint P-9): the run froze an active memory entry and every phase prompt
/// renders it, but the handoff a promotion opens with carries no memory section.
#[tokio::test]
async fn a_handoff_opening_carries_no_memory_section() {
    use crate::command::OpeningPath;
    use crate::graph::GraphSource as _;

    const BODY: &str = "Clear target/ when the sqlx offline data goes stale.";
    let harness = Harness::new().await;
    let scrubber = htui_core::scrub::MinimalScrubber::new([]);
    harness
        .orch
        .store
        .create_memory_entry(
            ids::PROJECT_HTUI,
            htui_core::model::NewMemoryEntry {
                id: htui_core::model::MemoryEntryId::new(),
                kind: htui_core::model::MemoryKind::Gotcha,
                subject: htui_core::model::MemorySubject::new("Build cache", &scrubber)
                    .expect("a plain subject"),
                body: htui_core::model::MemoryBody::new(BODY, &scrubber).expect("a plain body"),
                created_by: ids::USER,
                box_id: None,
            },
        )
        .await
        .expect("the store takes the entry");
    // A primary repo, so the parked step has a tree to chat in.
    let dir = tempfile::tempdir().expect("a throwaway root");
    let (_, row, snapshot, prd) =
        excerpt_prologue(&harness, dir.path(), "pub fn marker() {}\n").await;
    let (run, prd) = (row.id, prd.id);
    assert!(snapshot.memory.is_some(), "the run froze the entry");
    let events = harness
        .orch
        .store
        .step_events(prd)
        .await
        .expect("MemStore never fails a read")
        .expect("the step recorded its session");
    let phase_text = events
        .iter()
        .find(|event| event.seq == 0)
        .and_then(|event| event.payload["text"].as_str())
        .expect("seq 0 is the prompt")
        .to_owned();
    assert!(
        phase_text.contains("<section name=\"memory\">") && phase_text.contains(BODY),
        "the phase prompt renders the frozen memory:\n{phase_text}"
    );

    // The seed `claude` row resumes; with both restore routes off a promotion hands off.
    let mut agent = harness
        .orch
        .graphs()
        .agent(ids::AGENT_CLAUDE)
        .await
        .expect("the fake graph source never fails")
        .expect("the demo registry has the `claude` row");
    agent.settings["acp"]["session"] = serde_json::json!({ "load": false, "resume": false });
    htui_core::fixtures::edit_agent(&harness.orch.store, &agent)
        .await
        .expect("the row is rewritten");
    let CommandOutcome::Promoted { opening, .. } = harness
        .dispatch(Command::PromoteStep {
            run,
            step: prd,
            chat_open: false,
        })
        .await
        .expect("a parked step")
    else {
        panic!("`PromoteStep` answers `Promoted`");
    };
    let OpeningPath::Handoff { text, .. } = opening.path else {
        panic!("a row whose caps say no resume hands off");
    };
    assert!(!text.contains("name=\"memory\""), "{text}");
    assert!(!text.contains(BODY), "{text}");
}

/// MOD-37 review M-1: the fallback is best effort. A resumable promotion whose handoff
/// cannot be built (here the project has no `handoff` template) still resumes, with no
/// fallback, as it did before M5. A `Handoff` opening of the same step stays strict: it has
/// nothing else to open with.
#[tokio::test]
async fn a_resumable_promotion_with_no_handoff_template_still_resumes_with_no_fallback() {
    use crate::command::OpeningPath;
    use crate::graph::GraphSource as _;

    let harness = Harness::new().await;
    let dir = tempfile::tempdir().expect("a throwaway root");
    let (_, row, _, prd) = excerpt_prologue(&harness, dir.path(), "pub fn marker() {}\n").await;
    harness.orch.drop_template("handoff");
    let promote = async || {
        harness
            .dispatch(Command::PromoteStep {
                run: row.id,
                step: prd.id,
                chat_open: false,
            })
            .await
    };

    let outcome = promote().await.expect("a resume does not need the handoff");
    let CommandOutcome::Promoted { opening, .. } = outcome else {
        panic!("`PromoteStep` answers `Promoted`: {outcome:?}");
    };
    assert!(
        matches!(
            &opening.path,
            OpeningPath::Resume { text, .. } if text == crate::promote::RESUME_OPENING
        ),
        "{:?}",
        opening.path
    );
    assert!(
        matches!(&opening.path, OpeningPath::Resume { fallback: None, .. }),
        "no fallback: {:?}",
        opening.path
    );
    assert_eq!(opening.path.handoff(), None);

    // The same row with both restore routes off has only the handoff, and refuses.
    let mut agent = harness
        .orch
        .graphs()
        .agent(ids::AGENT_CLAUDE)
        .await
        .expect("the fake graph source never fails")
        .expect("the demo registry has the `claude` row");
    agent.settings["acp"]["session"] = serde_json::json!({ "load": false, "resume": false });
    htui_core::fixtures::edit_agent(&harness.orch.store, &agent)
        .await
        .expect("the row is rewritten");
    let refused = promote()
        .await
        .expect_err("a handoff opening needs its template");
    assert!(refused.to_string().contains("handoff"), "{refused}");
}
