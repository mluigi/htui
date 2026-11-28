//! The `integrate` topic of `tests`.
#![cfg(test)]

use super::*;

/// `resolve` of `FEAT-1` over `repo` alone.
async fn resolve_over(
    store: &MemStore,
    repo: RepoId,
) -> std::result::Result<Resolved, ResolveError> {
    let item = feat_1(store).await;
    resolve(
        store,
        &TestSource::claude(store),
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        Some(&[repo][..]),
        ids::BOX,
        None,
    )
    .await
}

/// MOD-133 M3 D4: a `pull_request` repo whose phases all isolate (the `worktree` default)
/// freezes the item's run branch beside its mode.
#[tokio::test]
async fn pull_request_freezes_its_run_branch() {
    let store = MemStore::demo();
    let repo = integrating_repo(&store, IntegrateMode::PullRequest).await;
    let key = feat_1(&store).await.key;
    let snapshot = resolve_over(&store, repo)
        .await
        .expect("a `pull_request` repo over `worktree` phases resolves")
        .snapshot;
    assert!(
        snapshot
            .phases
            .iter()
            .all(|phase| phase.isolation == Isolation::Worktree),
        "every seeded phase resolves to the `worktree` default"
    );
    assert_eq!(
        snapshot.integrate,
        BTreeMap::from([(
            repo,
            IntegrateSnapshot {
                mode: IntegrateMode::PullRequest,
                remote: "https://forge.example/o/core.git".to_owned(),
                target_branch: "main".to_owned(),
                run_branch: Some(format!("htui/item/{key}")),
            },
        )])
    );
}

/// F2 O-L2: a git repo row with no `default_branch` (which `chk_repo_git_fields` forbids)
/// refuses naming the repo instead of panicking the resolve.
#[test]
fn a_git_repo_without_a_default_branch_refuses_naming_it() {
    let now = chrono::Utc::now();
    let mut repo = super::super::Repo {
        id: RepoId::new(),
        project_id: ids::PROJECT_HTUI,
        name: "core".to_owned(),
        vcs: super::super::Vcs::Git,
        remote_url: Some("https://forge.example/o/core.git".to_owned()),
        default_branch: None,
        is_primary: true,
        archived_at: None,
        integrate: Some(IntegrateMode::Push),
        created_at: now,
        updated_at: now,
    };
    let error = super::super::target_branch(&repo).expect_err("no branch to land on");
    assert_eq!(
        error,
        ResolveError::IntegrateRefused {
            repo: "core".to_owned(),
            reason: super::super::integrate_without_default_branch("core"),
        }
    );
    assert_eq!(
        error.to_string(),
        "`core` is a git repo with no default branch: set one in Settings › Hierarchy"
    );
    repo.default_branch = Some("main".to_owned());
    assert_eq!(super::super::target_branch(&repo), Ok("main".to_owned()));
}

/// MOD-133 M3 D4: a `pull_request` repo refuses a phase that runs in place, naming the first
/// such phase in snapshot order and its isolation; `local` refuses the same way.
#[tokio::test]
async fn pull_request_refuses_a_shared_serialized_phase_naming_it() {
    for (isolation, first, sentence) in [
        (
            Isolation::SharedSerialized,
            "plan",
            "`core` integrates by `pull_request`, which needs `worktree` or `copy` \
                 isolation, but phase `plan` runs `shared_serialized`: set the phase's \
                 isolation, or set the repo to `local` or `push`",
        ),
        (
            Isolation::Local,
            "plan",
            "`core` integrates by `pull_request`, which needs `worktree` or `copy` \
                 isolation, but phase `plan` runs `local`: set the phase's isolation, or set \
                 the repo to `local` or `push`",
        ),
    ] {
        let store = store_with(|data| {
            for phase in &mut data.phases {
                if phase.graph_id == ids::GRAPH_HTUI_FEAT
                    && (phase.name == first || phase.name == "review")
                {
                    phase.isolation = Some(isolation);
                }
            }
        });
        let repo = integrating_repo(&store, IntegrateMode::PullRequest).await;
        let error = resolve_over(&store, repo)
            .await
            .expect_err("`pull_request` cannot run in place");
        assert_eq!(
            error,
            ResolveError::IntegrateRefused {
                repo: "core".to_owned(),
                reason: sentence.to_owned(),
            }
        );
        assert_eq!(error.to_string(), sentence);
    }

    // A `copy` phase isolates, so it resolves.
    let store = store_with(|data| {
        for phase in &mut data.phases {
            if phase.graph_id == ids::GRAPH_HTUI_FEAT && phase.name == "plan" {
                phase.isolation = Some(Isolation::Copy);
            }
        }
    });
    let repo = integrating_repo(&store, IntegrateMode::PullRequest).await;
    resolve_over(&store, repo)
        .await
        .expect("`copy` isolates, so `pull_request` runs over it");
}

/// MOD-133 M3 D4: a `push` repo freezes no run branch, and its entry's JSON has no
/// `run_branch` key, so a `push` snapshot keeps M1's bytes.
#[tokio::test]
async fn a_push_snapshot_keeps_its_bytes() {
    let store = MemStore::demo();
    let repo = integrating_repo(&store, IntegrateMode::Push).await;
    let snapshot = resolve_over(&store, repo)
        .await
        .expect("a `push` repo with a remote resolves")
        .snapshot;
    let entry = snapshot
        .integrate
        .get(&repo)
        .expect("the push repo is frozen");
    assert_eq!(entry.run_branch, None);
    assert_eq!(
        serde_json::to_string(entry).expect("the entry serialises"),
        r#"{"mode":"push","remote":"https://forge.example/o/core.git","target_branch":"main"}"#
    );
}

/// Plan D14, and the only case an empty scope is legitimate in.
#[tokio::test]
async fn empty_scope_with_primary_is_refused() {
    let store = MemStore::demo();
    let item = feat_1(&store).await;
    let source = TestSource::claude(&store);

    // The demo fixture seeds no `repo` rows at all, so there is no primary to overlap with and
    // an empty scope is what the item honestly has.
    let resolved = resolve(
        &store,
        &source,
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        Some(&[]),
        ids::BOX,
        None,
    )
    .await
    .expect("a project with no repository resolves to an empty scope");
    assert_eq!(resolved.repo_scope, Vec::<RepoId>::new());

    let repo = store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "htui".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the fixture project takes a repo");

    let error = resolve(
        &store,
        &source,
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        Some(&[]),
        ids::BOX,
        None,
    )
    .await
    .expect_err("an empty scope overlaps nothing, which defeats `claim_run`");
    assert_eq!(
        error,
        ResolveError::EmptyScopeWithPrimary {
            item: item.id,
            repo: repo.id,
        }
    );

    // No requested scope resolves to the primary repo, which is §4.7's "an empty
    // `touched_paths` overlaps the whole primary repo" expressed as a scope.
    let resolved = resolve(
        &store,
        &source,
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        ids::BOX,
        None,
    )
    .await
    .expect("the primary answers");
    assert_eq!(resolved.repo_scope, vec![repo.id]);
}

/// Plan D79: `StartRun`'s resolution writes §4.7's scope into the snapshot, beside the
/// `repo_scope` it derives from the same `touched_paths`.
#[tokio::test]
async fn resolve_writes_the_scope_into_the_snapshot() {
    let store = MemStore::demo();
    let core = store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "core".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the fixture project takes a repo");
    let mut item = feat_1(&store).await;
    item.touched_paths = vec!["src/**".to_owned()];

    let resolved = resolve(
        &store,
        &TestSource::claude(&store),
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        ids::BOX,
        None,
    )
    .await
    .expect("the seeded feature graph resolves");
    assert_eq!(resolved.repo_scope, vec![core.id]);
    assert_eq!(
        resolved.snapshot.scope,
        Some(RunScope {
            repos: BTreeMap::from([(
                core.id,
                RepoScope {
                    isolated: true,
                    local: false,
                    prefixes: vec!["src/".to_owned()],
                },
            )]),
        }),
        "every seeded phase resolves to the `worktree` default"
    );

    // A qualifier the project does not carry refuses before a run row exists.
    item.touched_paths = vec!["web:app/**".to_owned()];
    let error = resolve(
        &store,
        &TestSource::claude(&store),
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        ids::BOX,
        None,
    )
    .await
    .expect_err("`web` is no repo of the project");
    assert_eq!(
        error,
        ResolveError::UnknownTouchedRepo {
            item: item.id,
            name: "web".to_owned(),
        }
    );
}
