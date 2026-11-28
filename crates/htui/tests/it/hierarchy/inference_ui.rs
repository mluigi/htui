//! The `inference_ui` topic of `hierarchy`.

use super::*;

/// `i` asks the worker to infer the scope's workspace, once (D114).
#[tokio::test]
async fn i_sends_infer_repo_paths_for_the_scope() {
    let bench = SectionBench::new().await;
    let mut section = homed();
    let backend = demo();
    let opened = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    bench.reply(&mut section, &StoreReply::Hierarchy(Some(Box::new(opened))));
    let _ = bench.drained();

    bench.key(&mut section, "i");

    let emitted = bench.drained();
    assert!(
        matches!(
            emitted.as_slice(),
            [Action::Store(StoreRequest::InferRepoPaths(ws))] if *ws == ids::WORKSPACE_GRAPHICS
        ),
        "`i` is one request for the scope's workspace: {emitted:?}"
    );
}

/// `i` is a write, so it is refused while another write is in flight, as the other write keys are.
#[tokio::test]
async fn i_is_refused_while_a_write_is_in_flight() {
    let backend = demo();
    let with_repos = tree_with_two_repos(&backend).await;
    let bench = SectionBench::new().await;
    let mut section = homed();
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(with_repos))),
    );
    let _ = bench.drained();

    for _ in 0..3 {
        bench.key(&mut section, "j");
    }
    bench.key(&mut section, "p");
    let _ = bench.drained();
    bench.key(&mut section, "i");

    assert!(
        bench.drained().is_empty(),
        "no second request while `p` is in flight"
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still saving the repo \u{2014} wait for the store's answer"),
        "and the refusal names the write it is waiting for: {frame}"
    );
}

/// A new repo on a workspace with no root here has nothing to walk, so it is not followed (D136).
#[tokio::test]
async fn a_new_repo_on_a_workspace_without_a_root_is_not_followed() {
    let bench = SectionBench::new().await;
    let mut section = homed();
    let backend = demo();
    let opened = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(opened.clone()))),
    );
    let _ = bench.drained();

    bench.key(&mut section, "j");
    bench.key(&mut section, "n");
    type_at(&bench, &mut section, "core");
    bench.key(&mut section, "enter");
    let emitted = bench.drained();
    assert!(
        matches!(
            emitted.as_slice(),
            [Action::Store(StoreRequest::CreateRepo { .. })]
        ),
        "`Enter` creates the repo: {emitted:?}"
    );

    bench.reply(&mut section, &StoreReply::Hierarchy(Some(Box::new(opened))));

    let emitted = bench.drained();
    assert!(
        inferences(&emitted).is_empty(),
        "no root on this box, no inference: {emitted:?}"
    );
}

/// A new repo on a workspace with a root here is followed by exactly one inference (D136).
#[tokio::test]
async fn a_new_repo_on_a_workspace_with_a_root_is_followed_by_one_inference() {
    let bench = SectionBench::new().await;
    let mut section = homed();
    let backend = demo();
    let opened = with_root(
        demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await,
        "/srv/htui",
    );
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(opened.clone()))),
    );
    let _ = bench.drained();

    bench.key(&mut section, "j");
    bench.key(&mut section, "n");
    type_at(&bench, &mut section, "core");
    bench.key(&mut section, "enter");
    let emitted = bench.drained();
    assert!(
        matches!(
            emitted.as_slice(),
            [Action::Store(StoreRequest::CreateRepo { .. })]
        ),
        "`Enter` creates the repo: {emitted:?}"
    );

    bench.reply(&mut section, &StoreReply::Hierarchy(Some(Box::new(opened))));

    let emitted = bench.drained();
    assert_eq!(
        inferences(&emitted),
        vec![ids::WORKSPACE_GRAPHICS],
        "the applied `create_repo` is followed by one inference: {emitted:?}"
    );
}

/// A repo edited through `e`, with a root here, is followed by exactly one inference (D136).
#[tokio::test]
async fn an_edited_repo_on_a_workspace_with_a_root_is_followed_by_one_inference() {
    let backend = demo();
    let with_repos = with_root(tree_with_two_repos(&backend).await, "/srv/htui");
    let bench = SectionBench::new().await;
    let mut section = homed();
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(with_repos.clone()))),
    );
    let _ = bench.drained();

    for _ in 0..3 {
        bench.key(&mut section, "j");
    }
    bench.key(&mut section, "e");
    bench.key(&mut section, "enter");
    let emitted = bench.drained();
    assert!(
        matches!(
            emitted.as_slice(),
            [Action::Store(StoreRequest::UpdateRepo { .. })]
        ),
        "`Enter` updates the repo: {emitted:?}"
    );

    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(with_repos))),
    );

    let emitted = bench.drained();
    assert_eq!(
        inferences(&emitted),
        vec![ids::WORKSPACE_GRAPHICS],
        "the applied `update_repo` is followed by one inference: {emitted:?}"
    );
}

/// `p` changes no column inference reads, so it is never followed, root or not (P-8, D136).
#[tokio::test]
async fn p_is_not_followed_by_an_inference() {
    let backend = demo();
    let with_repos = with_root(tree_with_two_repos(&backend).await, "/srv/htui");
    let bench = SectionBench::new().await;
    let mut section = homed();
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(with_repos.clone()))),
    );
    let _ = bench.drained();

    for _ in 0..3 {
        bench.key(&mut section, "j");
    }
    bench.key(&mut section, "p");
    let _ = bench.drained();
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(with_repos))),
    );

    let emitted = bench.drained();
    assert!(
        inferences(&emitted).is_empty(),
        "`p` is not followed by an inference: {emitted:?}"
    );
}

/// An inference reply is a tree plus a notice built from its report (D117). Rendered from a
/// synthetic reply with fixed paths, so the frame does not move with a tempdir (H-10, D138).
/// `core` is the project's first repo, so it is the primary (MOD-106) and the frame says so.
#[tokio::test]
async fn an_inference_reply_renders_the_tree_and_the_report() {
    let backend = demo();
    let core = create_repo(&backend, "core", Some(CORE_REMOTE)).await;
    let docs = create_repo(&backend, "docs", None).await;
    let mut tree = with_root(
        demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await,
        "/srv/graphics",
    );
    for entry in &mut tree.projects[0].repos {
        if entry.repo.id == core {
            entry.local_path = Some(RepoBoxPath {
                repo_id: core,
                box_id: ids::BOX,
                local_path: "/srv/graphics/core".to_owned(),
                updated_at: entry.repo.updated_at,
            });
        }
    }
    let report = InferReport {
        root: Some("/srv/graphics".to_owned()),
        truncated: false,
        repos: vec![
            RepoInference {
                repo: core,
                name: "core".to_owned(),
                outcome: InferOutcome::Inferred {
                    path: "/srv/graphics/core".to_owned(),
                    by: MatchedBy::Remote,
                },
            },
            RepoInference {
                repo: docs,
                name: "docs".to_owned(),
                outcome: InferOutcome::NoMatch,
            },
        ],
    };

    let bench = SectionBench::new().await;
    let mut section = homed();
    bench.reply(
        &mut section,
        &StoreReply::RepoPathsInferred {
            tree: Box::new(tree),
            report,
        },
    );

    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(
            "inferred 1 of 2 \u{b7} no checkout: docs \u{2014} b on a repo sets it by hand"
        ),
        "the notice reports what was and was not inferred: {frame}"
    );
    insta::assert_snapshot!("inferred", frame);
}

/// The report is never prefixed by a refusal shown while the walk ran (R-57): once the reply lands
/// nothing is in flight. The follow-up is an edited repo's since MOD-116 M3 D17 (the root's write
/// left with the workspace row's verbs), and an editor's write leaves no notice to carry.
#[tokio::test]
async fn an_inference_report_drops_a_refusal_shown_during_the_walk() {
    let bench = SectionBench::new().await;
    let mut section = HierarchySection::new().with_home(None);
    let backend = demo();
    let rooted = with_root(tree_with_two_repos(&backend).await, "/srv/htui");
    let report = || InferReport {
        root: Some("/srv/htui".to_owned()),
        truncated: false,
        repos: vec![],
    };
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(rooted.clone()))),
    );
    let _ = bench.drained();

    // The follow-up: `alpha` edited and saved as it is.
    bench.key(&mut section, "j");
    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    bench.key(&mut section, "enter");
    bench.reply(
        &mut section,
        &StoreReply::Hierarchy(Some(Box::new(rooted.clone()))),
    );
    assert_eq!(inferences(&bench.drained()), vec![ids::WORKSPACE_GRAPHICS]);
    bench.key(&mut section, "e");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still inferring the repo paths \u{2014} wait for the store's answer"),
        "`e` is refused during the walk: {frame}"
    );
    assert!(
        !frame.contains("infer_repo_paths"),
        "no request name: {frame}"
    );
    bench.reply(
        &mut section,
        &StoreReply::RepoPathsInferred {
            tree: Box::new(rooted.clone()),
            report: report(),
        },
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("no repo in this workspace to infer"),
        "the report is shown: {frame}"
    );
    assert!(
        !frame.contains("wait for the store") && !frame.contains("stored as"),
        "nothing is in flight, and nothing is in front of it: {frame}"
    );

    // `i` carries no cause, and the refusal it provoked is not one.
    bench.key(&mut section, "i");
    let _ = bench.drained();
    bench.key(&mut section, "b");
    bench.reply(
        &mut section,
        &StoreReply::RepoPathsInferred {
            tree: Box::new(rooted),
            report: report(),
        },
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("no repo in this workspace to infer"),
        "the report is shown: {frame}"
    );
    assert!(
        !frame.contains("wait for the store") && !frame.contains("stored as"),
        "and nothing in front of it: {frame}"
    );
}

/// The notice grammar of D137, byte-exact, for every row of blueprint §6.5: no root, a truncated
/// scan, an empty workspace, and the counted sentence with each name list capped at three.
#[tokio::test]
async fn the_report_notice_names_what_was_not_inferred() {
    let inferred = || InferOutcome::Inferred {
        path: "/srv/graphics/core".to_owned(),
        by: MatchedBy::Remote,
    };
    let cases = [
        (
            InferReport {
                root: None,
                truncated: false,
                repos: vec![],
            },
            "no root on this box for this workspace \u{2014} e on the Workspaces tab sets its \
             folder, then i here"
                .to_owned(),
        ),
        (
            InferReport {
                root: Some("/srv/graphics".to_owned()),
                truncated: true,
                repos: vec![line("core", InferOutcome::ScanTruncated)],
            },
            format!("the scan stopped at {MAX_DIRS} directories; nothing inferred"),
        ),
        (
            InferReport {
                root: Some("/srv/graphics".to_owned()),
                truncated: false,
                repos: vec![],
            },
            "no repo in this workspace to infer".to_owned(),
        ),
        (
            InferReport {
                root: Some("/srv/graphics".to_owned()),
                truncated: false,
                repos: vec![
                    line("core", inferred()),
                    line("api", InferOutcome::AlreadySet),
                    line("docs", InferOutcome::NoMatch),
                    line("web", InferOutcome::Ambiguous { candidates: 2 }),
                ],
            },
            "inferred 1 of 3 \u{b7} 1 already set \u{b7} no checkout: docs \u{b7} ambiguous: web (2) \u{2014} b on a repo sets it by hand"
                .to_owned(),
        ),
        (
            InferReport {
                root: Some("/srv/graphics".to_owned()),
                truncated: false,
                repos: vec![
                    line("core", inferred()),
                    line("a1", InferOutcome::NoMatch),
                    line("a2", InferOutcome::NoMatch),
                    line("a3", InferOutcome::NoMatch),
                    line("a4", InferOutcome::NoMatch),
                    line("a5", InferOutcome::NoMatch),
                    line("gfx", InferOutcome::Refused("refused".to_owned())),
                ],
            },
            "inferred 1 of 7 \u{b7} no checkout: a1, a2, a3 +2 more \u{b7} refused: gfx \u{2014} b on a repo sets it by hand"
                .to_owned(),
        ),
        (
            InferReport {
                root: Some("/srv/graphics".to_owned()),
                truncated: false,
                repos: vec![line("core", inferred()), line("docs", inferred())],
            },
            "inferred 2 of 2".to_owned(),
        ),
    ];

    let backend = demo();
    let tree = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    for (report, expected) in cases {
        let bench = SectionBench::new().await;
        let mut section = homed();
        bench.reply(
            &mut section,
            &StoreReply::RepoPathsInferred {
                tree: Box::new(tree.clone()),
                report: report.clone(),
            },
        );
        let frame = bench.render_section(&section, 250);
        // The section's last row: the notice alone, the keys being the shell's (MOD-67 M6 T2).
        let notice = frame.lines().nth(29).unwrap_or_default().trim_end();
        assert_eq!(notice, expected, "{report:?} reads `{expected}`: {frame}");
    }
}

/// R1b B9: the "no root" notice follows the keys in force: the Workspaces tab's `edit` and this
/// section's `infer`, rebound, are named as rebound; `infer` unbound drops the step it would take.
#[tokio::test]
async fn the_no_root_notice_follows_the_keys_in_force() {
    let rootless = InferReport {
        root: None,
        truncated: false,
        repos: vec![],
    };
    let backend = demo();
    let tree = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    for (file, expected) in [
        (
            "[workspaces]\nedit = \"E\"\n[settings.hierarchy]\ninfer = \"I\"\n",
            "no root on this box for this workspace \u{2014} E on the Workspaces tab sets its \
             folder, then I here",
        ),
        (
            "[settings.hierarchy]\ninfer = []\n",
            "no root on this box for this workspace \u{2014} e on the Workspaces tab sets its folder",
        ),
    ] {
        let bench = SectionBench::new().await.with_keys(keys_from(file));
        let mut section = homed();
        bench.reply(
            &mut section,
            &StoreReply::RepoPathsInferred {
                tree: Box::new(tree.clone()),
                report: rootless.clone(),
            },
        );
        let frame = bench.render_section(&section, 250);
        let notice = frame.lines().nth(29).unwrap_or_default().trim_end();
        assert_eq!(notice, expected, "{file}: {frame}");
    }
}
